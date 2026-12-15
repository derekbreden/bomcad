use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Deserializer, Serialize};

use bomcad_erp_core::{Actor, CompanyCode, Currency, ErpError, ErpResult, Role, Unit};

/// Canonical writer ID for Books domain events.
pub const BOOKS_WRITER_ID: &str = "bomcad-books";

/// Canonical default plant & storage location for single-site small-business vaults.
pub const DEFAULT_PLANT: &str = "MAIN";
pub const DEFAULT_STORAGE_LOCATION: &str = "WH-MAIN";

/// Accounting reporting basis toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountingBasis {
    #[default]
    Accrual,
    Cash,
}

pub(crate) fn calendar_year(year: i32) -> ErpResult<std::ops::RangeInclusive<NaiveDate>> {
    let date = |month, day| NaiveDate::from_ymd_opt(year, month, day)
        .ok_or_else(|| ErpError::Validation(format!("Invalid year {year}")));
    Ok(date(1, 1)?..=date(12, 31)?)
}

/// Explicit sign-off metadata required for every mutating Books operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSignOff {
    /// Must be `true` to confirm an intentional owner/user action.
    #[serde(default)]
    pub confirmed: bool,
    /// Optional human actor ID (defaults to `"owner"` for private local vaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    /// Optional display name recorded in audit metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Optional role override (`admin`, `accountant`, `buyer`, `sales`, `agent`).
    /// Note: `agent` cannot self-approve financial postings or reconciliations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl Default for ActionSignOff {
    fn default() -> Self {
        Self {
            confirmed: false,
            actor_id: None,
            display_name: None,
            role: None,
        }
    }
}

impl ActionSignOff {
    pub fn owner_confirmed(actor_id: impl Into<String>) -> Self {
        let id = actor_id.into();
        Self {
            confirmed: true,
            display_name: Some(id.clone()),
            actor_id: Some(id),
            role: Some("admin".to_string()),
        }
    }

    /// Validates explicit confirmation and resolves an authorized [`Actor`].
    /// Refuses unconfirmed actions and prevents `Role::Agent` from executing human-signed postings.
    pub fn require_confirmed(&self, company: &CompanyCode, action_name: &str) -> ErpResult<Actor> {
        if !self.confirmed {
            return Err(ErpError::Validation(format!(
                "action '{action_name}' requires explicit user sign-off (`confirmed: true`)"
            )));
        }
        let actor_id = self
            .actor_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("owner")
            .to_string();
        let display_name = self
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&actor_id)
            .to_string();
        let role = match self
            .role
            .as_deref()
            .map(str::trim)
            .unwrap_or("admin")
            .to_ascii_lowercase()
            .as_str()
        {
            "admin" | "owner" => Role::Admin,
            "accountant" | "bookkeeper" | "cpa" => Role::Accountant,
            "buyer" => Role::Buyer,
            "sales" => Role::SalesRep,
            "planner" => Role::Planner,
            "warehouse" => Role::WarehouseOperator,
            "shop_floor" => Role::ShopFloorOperator,
            "engineer" => Role::Engineer,
            "quality_inspector" | "quality" => Role::QualityInspector,
            "auditor" => Role::Auditor,
            "agent" => {
                return Err(ErpError::Unauthorized {
                    actor: actor_id,
                    permission: "post_journal".to_string(),
                    company: format!(
                        "{company}: agents may propose changes but cannot sign off '{action_name}'"
                    ),
                });
            }
            other => {
                return Err(ErpError::Validation(format!(
                    "unsupported actor role '{other}' for Books action '{action_name}'"
                )));
            }
        };
        Ok(Actor {
            id: actor_id,
            display_name,
            roles: vec![role],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        })
    }
}

/// Honest boundary report showing what runs locally vs. sandbox fixtures vs. needs live provider access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderBoundaryStatus {
    pub local_ledger_sqlite: String,
    pub statement_import: String,
    pub live_bank_feeds: String,
    pub online_payment_links: String,
    pub receipt_ocr: String,
    pub us_sales_tax: String,
    pub payroll: String,
    pub live_money_connected: bool,
}

impl Default for ProviderBoundaryStatus {
    fn default() -> Self {
        Self {
            local_ledger_sqlite: "live_local (portable private SQLite WAL vault)".to_string(),
            statement_import: "live_local (CSV / OFX / QFX / JSON statement files)".to_string(),
            live_bank_feeds: "sandbox_fixture_only (Plaid/Teller credentials & OAuth required for live feeds)".to_string(),
            online_payment_links: "test_sandbox_only (Stripe/processor API keys & webhooks required for live funds)".to_string(),
            receipt_ocr: "The Mac app reads photos and PDFs on device. Review extracted fields before posting.".to_string(),
            us_sales_tax: "bounded_local_table (UsSalesTaxPack rate tables; state e-filing & full 50-state updates require external provider)".to_string(),
            payroll: "external_provider_import (imports Gusto/ADP register & reconciles withdrawals; payroll execution & W-2/941 filings stay external)".to_string(),
            live_money_connected: false,
        }
    }
}

/// Clickable evidence pointer shared across Web and native Mac Books views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    pub kind: String,
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
}

/// Flexible decimal deserializer accepting `"300.00"` strings or numeric JSON values.
pub fn de_decimal_flex<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Str(String),
        Int(i64),
        Uint(u64),
        Float(f64),
    }
    match Raw::deserialize(deserializer)? {
        Raw::Str(s) => s
            .trim()
            .parse::<Decimal>()
            .map_err(serde::de::Error::custom),
        Raw::Int(i) => Ok(Decimal::from(i)),
        Raw::Uint(u) => Ok(Decimal::from(u)),
        Raw::Float(f) => Decimal::try_from(f).map_err(serde::de::Error::custom),
    }
}

/// Flexible optional decimal deserializer.
pub fn de_opt_decimal_flex<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Null,
        Str(String),
        Int(i64),
        Uint(u64),
        Float(f64),
    }
    match Option::<Raw>::deserialize(deserializer)? {
        None | Some(Raw::Null) => Ok(None),
        Some(Raw::Str(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<Decimal>()
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
        Some(Raw::Int(i)) => Ok(Some(Decimal::from(i))),
        Some(Raw::Uint(u)) => Ok(Some(Decimal::from(u))),
        Some(Raw::Float(f)) => Decimal::try_from(f)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Rounds a monetary decimal to the currency's minor units (banker's rounding).
pub fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

/// Converts integer cents into an exact USD/2-decimal `Decimal`.
pub fn cents_to_decimal(cents: i64) -> Decimal {
    Decimal::new(cents, 2)
}

/// Converts a 2-decimal monetary `Decimal` to exact integer cents.
pub fn decimal_to_cents(amount: Decimal) -> i64 {
    let scaled = (amount * Decimal::from(100)).round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven);
    scaled.to_string().parse::<i64>().unwrap_or(0)
}

/// Formats a decimal to fixed 2-decimal string (e.g. `"1325.00"`), normalizing `-0.00` to `"0.00"`.
pub fn fmt_money_2(amount: Decimal) -> String {
    let rounded = round_ccy(amount, Currency::USD);
    let normalized = if rounded.is_zero() {
        Decimal::ZERO
    } else {
        rounded
    };
    format!("{normalized:.2}")
}

/// Flexible unit deserializer accepting `"ea"`, `"in"`, `"ft"`, `"lb"`, `"kg"`, etc. via `Unit::parse`.
pub fn de_unit_flex<'de, D>(deserializer: D) -> Result<Unit, D::Error>
where
    D: Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    Unit::parse(&s).map_err(serde::de::Error::custom)
}

/// Flexible optional unit deserializer.
pub fn de_opt_unit_flex<'de, D>(deserializer: D) -> Result<Option<Unit>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => Unit::parse(&s).map(Some).map_err(serde::de::Error::custom),
    }
}

/// Helper to convert a `NaiveDate` to deterministic noon UTC timestamp.
pub fn date_to_utc(date: NaiveDate) -> chrono::DateTime<chrono::Utc> {
    date.and_hms_opt(12, 0, 0)
        .expect("12:00:00 is always valid")
        .and_utc()
}

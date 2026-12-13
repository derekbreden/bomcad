//! Fixed assets, depreciation (MACRS/Sec 179/Straight-Line), Form 4797 dispositions,
//! loan & operating LOC amortization, and IRS 1099-NEC / 1099-MISC (Box 1 Rent) tracking.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Currency, DimensionTags, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts,
};

use crate::accounts::{
    AccountRole, build_finance_engine, find_existing_journal, load_accounts_catalog,
    require_active_account, small_biz_accounts,
};
use crate::tax_payroll::ensure_system_books_account;
use crate::types::{ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy};
use crate::vault::BooksWorkspace;

/// Other-income account credited on net gain from fixed asset / breeding livestock disposal (Form 4797).
pub const GAIN_ON_ASSET_DISPOSAL_ACCOUNT: &str = "4900";
/// Other-expense account debited on net loss from fixed asset / breeding livestock disposal (Form 4797).
pub const LOSS_ON_ASSET_DISPOSAL_ACCOUNT: &str = "6590";
/// IRS statutory 1099-NEC / 1099-MISC Box 1 reporting threshold ($600.00).
pub const IRS_1099_THRESHOLD_CENTS: i64 = 60_000;

// Official IRS Publication 946, Appendix A, Table A-1 (GDS Half-Year Convention) percentages.
// Every table sums to exactly 100.000% (1.00000).
const MACRS_5_HY: &[&str] = &["0.2000", "0.3200", "0.1920", "0.1152", "0.1152", "0.0576"];
const MACRS_7_HY: &[&str] = &[
    "0.1429", "0.2449", "0.1749", "0.1249", "0.0893", "0.0892", "0.0893", "0.0446",
];
const MACRS_10_HY: &[&str] = &[
    "0.1000", "0.1800", "0.1440", "0.1152", "0.0922", "0.0737", "0.0655", "0.0655", "0.0656",
    "0.0655", "0.0328",
];
const MACRS_15_HY: &[&str] = &[
    "0.0500", "0.0950", "0.0855", "0.0770", "0.0693", "0.0623", "0.0590", "0.0590", "0.0591",
    "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0295",
];
const MACRS_20_HY: &[&str] = &[
    "0.03750", "0.07219", "0.06677", "0.06177", "0.05713", "0.05285", "0.04888", "0.04522",
    "0.04462", "0.04461", "0.04462", "0.04461", "0.04462", "0.04461", "0.04462", "0.04461",
    "0.04462", "0.04461", "0.04462", "0.04461", "0.02231",
];

// ============================================================================
// 1. Fixed Asset & Livestock Basis Register (MACRS / Sec 179 / Form 4797)
// ============================================================================

/// Depreciation method supported by the fixed asset subledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepreciationMethod {
    StraightLine,
    Macrs5,
    Macrs7,
    Macrs10,
    Macrs15,
    Macrs20,
    Section179,
}

impl DepreciationMethod {
    pub fn macrs_table(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Macrs5 => Some(MACRS_5_HY),
            Self::Macrs7 => Some(MACRS_7_HY),
            Self::Macrs10 => Some(MACRS_10_HY),
            Self::Macrs15 => Some(MACRS_15_HY),
            Self::Macrs20 => Some(MACRS_20_HY),
            Self::StraightLine | Self::Section179 => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StraightLine => "straight_line",
            Self::Macrs5 => "macrs_5yr_hy",
            Self::Macrs7 => "macrs_7yr_hy",
            Self::Macrs10 => "macrs_10yr_hy",
            Self::Macrs15 => "macrs_15yr_hy",
            Self::Macrs20 => "macrs_20yr_hy",
            Self::Section179 => "section_179",
        }
    }
}

/// Livestock tax classification distinguishing raised breeding ($0 basis, Form 4797 Sec 1231),
/// purchased breeding (5-yr MACRS, Sec 1245 recapture), and feeder resale (Schedule F Line 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivestockClass {
    #[default]
    None,
    /// Cash-basis raised breeding cattle/swine/horses: $0.00 tax basis, non-depreciable,
    /// 100% Form 4797 Part I Sec 1231 capital gain when held >= required holding period.
    RaisedBreeding,
    /// Purchased breeding bulls/cows/heifers: positive purchase basis, depreciable (MACRS 5-yr / Sec 179),
    /// subject to Form 4797 Part III Sec 1245 ordinary recapture on disposal.
    PurchasedBreeding,
    /// Feeder/market livestock bought for resale: non-depreciable; cost basis recovered on
    /// Schedule F Line 1b in the year of sale (ordinary farm income).
    FeederResale,
}

/// Request to register a fixed asset or livestock basis lot in the subledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterFixedAssetRequest {
    pub asset_id: String,
    pub name: String,
    #[serde(default = "default_asset_category")]
    pub category: String,
    pub in_service_date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub cost_basis: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    /// Useful life in months (used by `StraightLine`; defaults to 60 months).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_life_months: Option<u32>,
    /// Optional partial Section 179 immediate expensing election taken in the in-service year
    /// before MACRS is applied to the remaining depreciable basis.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub section_179_election: Option<Decimal>,
    #[serde(default)]
    pub livestock_class: LivestockClass,
    #[serde(default = "default_fixed_asset_acct")]
    pub asset_account: String,
    /// Optional funding account (e.g. `1100` Bank or `2500` Loans Payable). When provided and
    /// `cost_basis > 0`, posts balanced `Dr 1500 Fixed Assets / Cr funding_account`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_or_vin: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_asset_category() -> String {
    "equipment".to_string()
}

fn default_fixed_asset_acct() -> String {
    accounts::FIXED_ASSETS.to_string()
}

/// Fixed asset or livestock register record with live accumulated depreciation & disposal state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAsset {
    pub asset_id: String,
    pub name: String,
    pub category: String,
    pub in_service_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    pub useful_life_months: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub section_179_election: Decimal,
    pub livestock_class: LivestockClass,
    pub asset_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_or_vin: Option<String>,
    pub notes: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_book_value: Decimal,
    #[serde(default)]
    pub depreciated_tax_years: Vec<i32>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquisition_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposal: Option<AssetDisposalRecord>,
}

/// Request to compute and post an annual depreciation run (`Dr 6520 / Cr 1590`) with `DimensionTags`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostDepreciationRunRequest {
    pub run_id: String,
    pub tax_year: i32,
    pub posting_date: NaiveDate,
    /// Optional subset of `asset_id`s; empty runs all eligible active depreciable assets.
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationLineSummary {
    pub asset_id: String,
    pub asset_name: String,
    pub method: DepreciationMethod,
    pub recovery_year: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub section_179_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub regular_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_adjusted_basis: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationRunResult {
    pub run_id: String,
    pub tax_year: i32,
    pub posting_date: NaiveDate,
    pub idempotent_replay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_depreciation: Decimal,
    pub lines: Vec<DepreciationLineSummary>,
}

/// Request to dispose (sell or trade in) a fixed asset or livestock lot and compute Form 4797.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisposeFixedAssetRequest {
    pub disposal_id: String,
    pub asset_id: String,
    pub disposal_date: NaiveDate,
    /// Sale proceeds or fair-market trade-in allowance (post-TCJA personal property trade-ins
    /// are taxable Form 4797 dispositions).
    #[serde(deserialize_with = "de_decimal_flex")]
    pub sale_proceeds: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub disposal_costs: Decimal,
    /// Account debited for net proceeds (defaults to `1100` Checking; can be `1500` for trade-in).
    #[serde(default = "default_checking_acct")]
    pub proceeds_account: String,
    #[serde(default = "default_true_flag")]
    pub post_to_ledger: bool,
    /// True for breeding cattle & horses (24-month IRC § 1231(b)(3)(A) holding period vs 12-month
    /// for swine/sheep/machinery).
    #[serde(default = "default_true_flag")]
    pub is_cattle_or_horse: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_checking_acct() -> String {
    small_biz_accounts::CHECKING.to_string()
}

fn default_true_flag() -> bool {
    true
}

/// Form 4797 (or Schedule F Line 1 for feeder livestock) disposition record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetDisposalRecord {
    pub disposal_id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub livestock_class: LivestockClass,
    pub in_service_date: NaiveDate,
    pub disposal_date: NaiveDate,
    pub holding_months: i32,
    pub is_long_term_1231: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub adjusted_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub sale_proceeds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub disposal_costs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_proceeds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gain_loss: Decimal,
    /// Form 4797 Part III IRC § 1245 ordinary depreciation recapture (`min(gain, accum_depr)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub section_1245_recapture: Decimal,
    /// Form 4797 Part I IRC § 1231 capital gain (if > 0) or § 1231 ordinary loss (if < 0).
    #[serde(with = "rust_decimal::serde::str")]
    pub section_1231_gain_loss: Decimal,
    /// Ordinary gain/loss (Sec 1245 recapture + short-term Part II + Schedule F feeder resale).
    #[serde(with = "rust_decimal::serde::str")]
    pub ordinary_gain_loss: Decimal,
    pub form_4797_part: String,
    pub form_classification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAssetScheduleRow {
    pub asset_id: String,
    pub name: String,
    pub category: String,
    pub in_service_date: NaiveDate,
    pub method: DepreciationMethod,
    pub livestock_class: LivestockClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub salvage_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_year_depreciation: Decimal,
    pub current_year_posted: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub adjusted_tax_basis: Decimal,
    pub status: String,
}

/// Complete annual Fixed Asset, Form 4562 Depreciation, and Form 4797 Disposition schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAssetSchedule {
    pub tax_year: i32,
    pub rows: Vec<FixedAssetScheduleRow>,
    pub form_4797_disposals: Vec<AssetDisposalRecord>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_current_year_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_book_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_section_1245_recapture: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_section_1231_gain_loss: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ordinary_gain_loss: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FixedAssetRegisteredPayload {
    asset_id: String,
    name: String,
    category: String,
    in_service_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    salvage_value: Decimal,
    method: DepreciationMethod,
    useful_life_months: u32,
    #[serde(with = "rust_decimal::serde::str")]
    section_179_election: Decimal,
    livestock_class: LivestockClass,
    asset_account: AccountCode,
    enterprise_tag: Option<String>,
    serial_or_vin: Option<String>,
    notes: String,
    acquisition_journal_id: Option<String>,
}

/// Registers a fixed asset or livestock basis record (idempotent by `asset_id`).
pub fn register_fixed_asset(
    ws: &BooksWorkspace,
    req: RegisterFixedAssetRequest,
) -> ErpResult<FixedAsset> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.register")?;
    let aid = req.asset_id.trim();
    if aid.is_empty() {
        return Err(ErpError::Validation("asset_id must not be empty".into()));
    }
    if req.name.trim().is_empty() {
        return Err(ErpError::Validation("asset name must not be empty".into()));
    }

    if let Some(existing) = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == aid)
    {
        return Ok(existing);
    }

    let ccy = ws.currency();
    let cost_basis = round_ccy(req.cost_basis, ccy);
    let salvage_value = round_ccy(req.salvage_value, ccy);
    if cost_basis < Decimal::ZERO || salvage_value < Decimal::ZERO {
        return Err(ErpError::Validation(
            "cost_basis and salvage_value cannot be negative".into(),
        ));
    }
    if salvage_value > cost_basis {
        return Err(ErpError::Validation(
            "salvage_value cannot exceed cost_basis".into(),
        ));
    }

    match req.livestock_class {
        LivestockClass::RaisedBreeding => {
            if cost_basis != Decimal::ZERO {
                return Err(ErpError::Validation(
                    "RaisedBreeding livestock has $0.00 tax cost basis on cash-basis farms; use PurchasedBreeding for purchased animals with positive basis".into(),
                ));
            }
        }
        LivestockClass::None | LivestockClass::PurchasedBreeding | LivestockClass::FeederResale => {
            if cost_basis <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "cost_basis must be positive for non-raised fixed assets and purchased livestock".into(),
                ));
            }
        }
    }

    let sec179 = match req.section_179_election {
        Some(v) => {
            let r = round_ccy(v, ccy);
            if r < Decimal::ZERO || r > cost_basis {
                return Err(ErpError::Validation(format!(
                    "section_179_election ({r}) must be within 0..={cost_basis}"
                )));
            }
            if matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) && r > Decimal::ZERO
            {
                return Err(ErpError::Validation(
                    "Section 179 is not permitted on RaisedBreeding or FeederResale livestock".into(),
                ));
            }
            r
        }
        None if req.method == DepreciationMethod::Section179
            && !matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) =>
        {
            cost_basis
        }
        None => Decimal::ZERO,
    };

    let useful_life_months = req.useful_life_months.unwrap_or(match req.method {
        DepreciationMethod::StraightLine => 60,
        DepreciationMethod::Macrs5 => 60,
        DepreciationMethod::Macrs7 => 84,
        DepreciationMethod::Macrs10 => 120,
        DepreciationMethod::Macrs15 => 180,
        DepreciationMethod::Macrs20 => 240,
        DepreciationMethod::Section179 => 12,
    });
    if useful_life_months == 0 {
        return Err(ErpError::Validation(
            "useful_life_months must be positive".into(),
        ));
    }

    ensure_system_books_account(
        ws,
        &req.sign_off,
        accounts::FIXED_ASSETS,
        "Property, Plant & Equipment",
        AccountType::Asset,
        AccountRole::Other,
        Some("Form 4562 Fixed Assets"),
    )?;
    let catalog = load_accounts_catalog(ws)?;
    let asset_acct = require_active_account(&catalog, &req.asset_account)?;

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut acq_je_id = None;
    if let Some(ref fund_code) = req
        .funding_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && cost_basis > Decimal::ZERO
    {
        let fund_acct = require_active_account(&catalog, fund_code)?;
        let je_id = format!("FA-ACQ-{aid}");
        let mut dims = DimensionTags::new()
            .with_tax_line_hint("Form 4562 Fixed Asset Acquisition")
            .with_custom("asset_id", aid)
            .with_custom("cash_flow_activity", "investing");
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Capitalize fixed asset {} ({})", aid, req.name.trim());
        let entry = JournalEntry {
            id: je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.in_service_date,
            document_date: req.in_service_date,
            period: FiscalPeriod::from_date(req.in_service_date),
            reference: format!("FA-ACQ:{aid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(asset_acct.code.clone(), cost_basis, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(fund_acct.code, cost_basis, ccy, memo),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        acq_je_id = Some(posted.entry.id);
    }

    let payload = FixedAssetRegisteredPayload {
        asset_id: aid.to_string(),
        name: req.name.trim().to_string(),
        category: req.category.trim().to_string(),
        in_service_date: req.in_service_date,
        cost_basis,
        salvage_value,
        method: req.method,
        useful_life_months,
        section_179_election: sec179,
        livestock_class: req.livestock_class,
        asset_account: asset_acct.code.clone(),
        enterprise_tag: ent_tag.clone(),
        serial_or_vin: req
            .serial_or_vin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        notes: req.notes.trim().to_string(),
        acquisition_journal_id: acq_je_id.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        aid,
        "books.fixed_asset_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.in_service_date));
    ws.store().append(&[ev])?;

    Ok(FixedAsset {
        asset_id: payload.asset_id,
        name: payload.name,
        category: payload.category,
        in_service_date: payload.in_service_date,
        cost_basis: payload.cost_basis,
        salvage_value: payload.salvage_value,
        method: payload.method,
        useful_life_months: payload.useful_life_months,
        section_179_election: payload.section_179_election,
        livestock_class: payload.livestock_class,
        asset_account: payload.asset_account,
        enterprise_tag: payload.enterprise_tag,
        serial_or_vin: payload.serial_or_vin,
        notes: payload.notes,
        accumulated_depreciation: Decimal::ZERO,
        net_book_value: payload.cost_basis,
        depreciated_tax_years: vec![],
        status: "active".to_string(),
        acquisition_journal_id: payload.acquisition_journal_id,
        disposal: None,
    })
}

/// Computes exact statutory depreciation `(sec179_part, regular_depr, recovery_year)` for one
/// asset in `tax_year`, respecting MACRS half-year tables, Section 179, Straight-Line salvage,
/// disposition-year half-year rule, and non-depreciable livestock classes.
pub fn compute_asset_year_depreciation(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_year: Option<i32>,
    currency: Currency,
) -> (Decimal, Decimal, u32) {
    if matches!(
        asset.livestock_class,
        LivestockClass::RaisedBreeding | LivestockClass::FeederResale
    ) {
        return (Decimal::ZERO, Decimal::ZERO, 0);
    }
    if tax_year < asset.in_service_date.year() {
        return (Decimal::ZERO, Decimal::ZERO, 0);
    }
    if let Some(dy) = disposal_year {
        if tax_year > dy {
            return (Decimal::ZERO, Decimal::ZERO, 0);
        }
        // Treas. Reg. § 1.168(d)-1(b)(3)(ii): no MACRS depreciation if placed in service and
        // disposed in the exact same tax year.
        if dy == asset.in_service_date.year()
            && asset.method != DepreciationMethod::StraightLine
        {
            return (Decimal::ZERO, Decimal::ZERO, 1);
        }
    }

    let recovery_year = (tax_year - asset.in_service_date.year() + 1) as u32;
    let depreciable_cap = match asset.method {
        DepreciationMethod::StraightLine => {
            (asset.cost_basis - asset.salvage_value - prior_accumulated).max(Decimal::ZERO)
        }
        _ => (asset.cost_basis - prior_accumulated).max(Decimal::ZERO),
    };
    if depreciable_cap <= Decimal::ZERO {
        return (Decimal::ZERO, Decimal::ZERO, recovery_year);
    }

    match asset.method {
        DepreciationMethod::Section179 => {
            if recovery_year == 1 {
                let sec179 = asset.cost_basis.min(depreciable_cap);
                (round_ccy(sec179, currency), Decimal::ZERO, 1)
            } else {
                (Decimal::ZERO, Decimal::ZERO, recovery_year)
            }
        }
        DepreciationMethod::StraightLine => {
            let total_depreciable = (asset.cost_basis - asset.salvage_value).max(Decimal::ZERO);
            let life_months = Decimal::from(asset.useful_life_months.max(1));
            let active_months: u32 = if tax_year == asset.in_service_date.year() {
                let end_month = if disposal_year == Some(tax_year) {
                    asset
                        .disposal
                        .as_ref()
                        .map(|d| d.disposal_date.month())
                        .unwrap_or(12)
                } else {
                    12
                };
                end_month.saturating_sub(asset.in_service_date.month()) + 1
            } else if disposal_year == Some(tax_year) {
                asset
                    .disposal
                    .as_ref()
                    .map(|d| d.disposal_date.month())
                    .unwrap_or(6)
            } else {
                12
            };
            let raw = total_depreciable * Decimal::from(active_months) / life_months;
            let amt = round_ccy(raw, currency).min(depreciable_cap);
            (Decimal::ZERO, amt, recovery_year)
        }
        macrs => {
            let table = macrs.macrs_table().expect("MACRS table present");
            let idx = (recovery_year - 1) as usize;
            let sec179_this_year = if recovery_year == 1 {
                asset.section_179_election.min(depreciable_cap)
            } else {
                Decimal::ZERO
            };
            let macrs_basis = (asset.cost_basis - asset.section_179_election).max(Decimal::ZERO);
            let remaining_after_179 = (depreciable_cap - sec179_this_year).max(Decimal::ZERO);
            let regular = if idx < table.len() && macrs_basis > Decimal::ZERO {
                let pct: Decimal = table[idx].parse().expect("valid IRS MACRS percentage");
                let mut raw = macrs_basis * pct;
                // Half-year convention disposal rule: 50% of normal annual MACRS in disposal year.
                if disposal_year == Some(tax_year) {
                    raw /= Decimal::from(2);
                }
                round_ccy(raw, currency).min(remaining_after_179)
            } else {
                Decimal::ZERO
            };
            (round_ccy(sec179_this_year, currency), regular, recovery_year)
        }
    }
}

/// Computes exact IRS MACRS / Section 179 / Straight-Line depreciation for `tax_year` and posts
/// ONE balanced `Dr 6520 Depreciation Expense / Cr 1590 Accumulated Depreciation` journal entry
/// with per-asset `DimensionTags`. Strictly idempotent by `run_id` and guards against double-
/// depreciating the same `(asset_id, tax_year)`.
pub fn post_depreciation_run(
    ws: &BooksWorkspace,
    req: PostDepreciationRunRequest,
) -> ErpResult<DepreciationRunResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.depreciate")?;
    let run_id = req.run_id.trim();
    if run_id.is_empty() {
        return Err(ErpError::Validation("run_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        aggregate_id: Some(run_id.to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        let mut prev: DepreciationRunResult = serde_json::from_value(ev.payload)?;
        prev.idempotent_replay = true;
        return Ok(prev);
    }

    ensure_system_books_account(
        ws,
        &req.sign_off,
        accounts::DEPRECIATION_EXPENSE,
        "Depreciation Expense",
        AccountType::Expense,
        AccountRole::Expense,
        Some("Form 4562 / Schedule C Line 13 / Schedule F Line 14"),
    )?;
    ensure_system_books_account(
        ws,
        &req.sign_off,
        accounts::ACCUMULATED_DEPRECIATION,
        "Accumulated Depreciation",
        AccountType::ContraAsset,
        AccountRole::Other,
        Some("Form 4562 Accumulated Depreciation"),
    )?;

    let filter_ids: BTreeSet<String> = req
        .asset_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let assets = list_fixed_assets(ws)?;
    let ccy = ws.currency();
    let mut lines = Vec::new();
    let mut je_lines = Vec::new();
    let mut total_depr = Decimal::ZERO;

    for asset in &assets {
        if !filter_ids.is_empty() && !filter_ids.contains(&asset.asset_id) {
            continue;
        }
        if asset.depreciated_tax_years.contains(&req.tax_year) {
            continue;
        }
        let disposal_year = asset.disposal.as_ref().map(|d| d.disposal_date.year());
        let (sec179, regular, rec_yr) = compute_asset_year_depreciation(
            asset,
            req.tax_year,
            asset.accumulated_depreciation,
            disposal_year,
            ccy,
        );
        let total = round_ccy(sec179 + regular, ccy);
        if total <= Decimal::ZERO {
            continue;
        }

        let mut dims = DimensionTags::new()
            .with_tax_line_hint(if sec179 > Decimal::ZERO {
                "Form 4562 Part I Section 179 / Part III MACRS Depreciation"
            } else {
                "Form 4562 Depreciation Expense"
            })
            .with_custom("asset_id", &asset.asset_id)
            .with_custom("depreciation_method", asset.method.label())
            .with_custom("tax_year", req.tax_year.to_string());
        if let Some(ref ent) = asset.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }

        let memo = format!(
            "TY{} depreciation ({} yr {}) — {} [{}]",
            req.tax_year,
            asset.method.label(),
            rec_yr,
            asset.name,
            asset.asset_id
        );
        je_lines.push(
            JournalLine::debit(accounts::DEPRECIATION_EXPENSE, total, ccy, memo.clone())
                .with_dimensions(dims.clone()),
        );
        je_lines.push(
            JournalLine::credit(accounts::ACCUMULATED_DEPRECIATION, total, ccy, memo)
                .with_dimensions(dims),
        );

        let ending_accum = round_ccy(asset.accumulated_depreciation + total, ccy);
        let ending_basis = round_ccy(asset.cost_basis - ending_accum, ccy);
        total_depr += total;

        lines.push(DepreciationLineSummary {
            asset_id: asset.asset_id.clone(),
            asset_name: asset.name.clone(),
            method: asset.method,
            recovery_year: rec_yr,
            section_179_amount: sec179,
            regular_depreciation: regular,
            total_depreciation: total,
            ending_accumulated_depreciation: ending_accum,
            ending_adjusted_basis: ending_basis,
            enterprise_tag: asset.enterprise_tag.clone(),
        });
    }

    let mut journal_entry_id = None;
    if !je_lines.is_empty() {
        let je_id = format!("DEPR-{run_id}");
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: format!("DEPR:{}:{}", req.tax_year, run_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        journal_entry_id = Some(posted.entry.id);
    }

    let result = DepreciationRunResult {
        run_id: run_id.to_string(),
        tax_year: req.tax_year,
        posting_date: req.posting_date,
        idempotent_replay: false,
        journal_entry_id,
        total_depreciation: round_ccy(total_depr, ccy),
        lines,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_depreciation_run",
        run_id,
        "books.depreciation_posted",
        serde_json::to_value(&result)?,
    )
    .with_occurred_at(date_to_utc(req.posting_date));
    ws.store().append(&[ev])?;
    Ok(result)
}

/// Disposes (sells or trades in) a fixed asset or livestock lot, computing exact IRS Form 4797
/// Section 1245 ordinary depreciation recapture vs Section 1231 capital gain/loss (or Schedule F
/// Line 1 ordinary gain/loss for feeder resale livestock) and posting a balanced disposal journal.
pub fn dispose_fixed_asset(
    ws: &BooksWorkspace,
    req: DisposeFixedAssetRequest,
) -> ErpResult<AssetDisposalRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.dispose")?;
    let did = req.disposal_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("disposal_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        event_type: Some("books.fixed_asset_disposed".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
        if rec.disposal_id == did {
            return Ok(rec);
        }
    }

    let asset = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == req.asset_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("fixed asset '{}' not found", req.asset_id))
        })?;
    if asset.disposal.is_some() {
        return Err(ErpError::Validation(format!(
            "fixed asset '{}' has already been disposed",
            asset.asset_id
        )));
    }
    if req.disposal_date < asset.in_service_date {
        return Err(ErpError::Validation(format!(
            "disposal_date ({}) precedes asset in_service_date ({})",
            req.disposal_date, asset.in_service_date
        )));
    }

    let ccy = ws.currency();
    let sale_proceeds = round_ccy(req.sale_proceeds, ccy);
    let disposal_costs = round_ccy(req.disposal_costs, ccy);
    if sale_proceeds < Decimal::ZERO || disposal_costs < Decimal::ZERO {
        return Err(ErpError::Validation(
            "sale_proceeds and disposal_costs cannot be negative".into(),
        ));
    }

    let net_proceeds = round_ccy(sale_proceeds - disposal_costs, ccy);
    let adjusted_basis = round_ccy(asset.cost_basis - asset.accumulated_depreciation, ccy);
    let total_gain_loss = round_ccy(net_proceeds - adjusted_basis, ccy);
    let holding_months = full_months_between(asset.in_service_date, req.disposal_date);
    let required_1231_months = match asset.livestock_class {
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding
            if req.is_cattle_or_horse =>
        {
            24
        }
        _ => 12,
    };
    let is_long_term_1231 = match asset.livestock_class {
        LivestockClass::FeederResale => false,
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding => {
            holding_months >= required_1231_months
        }
        LivestockClass::None => {
            // IRC § 1231(b)(1): held MORE than 1 year (strictly > 12 months).
            req.disposal_date > add_months(asset.in_service_date, 12)
        }
    };

    let (sec1245, sec1231, ordinary, part, classification) =
        if asset.livestock_class == LivestockClass::FeederResale {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                total_gain_loss,
                "Schedule F Part I Line 1".to_string(),
                "Schedule F Line 1 (Livestock Purchased for Resale — Ordinary Farm Income)"
                    .to_string(),
            )
        } else if total_gain_loss > Decimal::ZERO {
            let recapture = total_gain_loss.min(asset.accumulated_depreciation);
            let excess = total_gain_loss - recapture;
            if is_long_term_1231 {
                let (part, cls) = if recapture > Decimal::ZERO && excess > Decimal::ZERO {
                    (
                        "Form 4797 Part III + Part I".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Recapture) + Part I (Sec 1231 Capital Gain)".to_string(),
                    )
                } else if recapture > Decimal::ZERO {
                    (
                        "Form 4797 Part III".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Depreciation Recapture)".to_string(),
                    )
                } else {
                    (
                        "Form 4797 Part I".to_string(),
                        "Form 4797 Part I (Sec 1231 Long-Term Capital Gain)".to_string(),
                    )
                };
                (recapture, excess, recapture, part, cls)
            } else {
                (
                    recapture,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Gain)".to_string(),
                )
            }
        } else if total_gain_loss < Decimal::ZERO {
            if is_long_term_1231 {
                (
                    Decimal::ZERO,
                    total_gain_loss,
                    Decimal::ZERO,
                    "Form 4797 Part I".to_string(),
                    "Form 4797 Part I (Sec 1231 Ordinary Loss)".to_string(),
                )
            } else {
                (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Loss)".to_string(),
                )
            }
        } else {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                "Form 4797".to_string(),
                "Form 4797 (Break-Even Disposition)".to_string(),
            )
        };

    let mut journal_entry_id = None;
    if req.post_to_ledger
        && (net_proceeds != Decimal::ZERO
            || asset.cost_basis != Decimal::ZERO
            || asset.accumulated_depreciation != Decimal::ZERO)
    {
        ensure_system_books_account(
            ws,
            &req.sign_off,
            accounts::FIXED_ASSETS,
            "Property, Plant & Equipment",
            AccountType::Asset,
            AccountRole::Other,
            Some("Form 4562 Fixed Assets"),
        )?;
        ensure_system_books_account(
            ws,
            &req.sign_off,
            accounts::ACCUMULATED_DEPRECIATION,
            "Accumulated Depreciation",
            AccountType::ContraAsset,
            AccountRole::Other,
            Some("Form 4562 Accumulated Depreciation"),
        )?;
        ensure_system_books_account(
            ws,
            &req.sign_off,
            GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
            "Gain on Disposal of Assets (Form 4797)",
            AccountType::Revenue,
            AccountRole::Revenue,
            Some("Form 4797 Gain"),
        )?;
        ensure_system_books_account(
            ws,
            &req.sign_off,
            LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
            "Loss on Disposal of Assets (Form 4797)",
            AccountType::Expense,
            AccountRole::Expense,
            Some("Form 4797 Loss"),
        )?;

        let catalog = load_accounts_catalog(ws)?;
        let proceeds_acct = require_active_account(&catalog, &req.proceeds_account)?;

        let mut dims = DimensionTags::new()
            .with_tax_line_hint(classification.clone())
            .with_custom("asset_id", &asset.asset_id)
            .with_custom("form_4797_part", &part)
            .with_custom("section_1245_recapture", sec1245.to_string())
            .with_custom("section_1231_gain_loss", sec1231.to_string());
        if let Some(ref ent) = asset.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }

        let mut je_lines = Vec::new();
        if net_proceeds > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    proceeds_acct.code,
                    net_proceeds,
                    ccy,
                    format!("Disposal proceeds — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        } else if net_proceeds < Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    proceeds_acct.code,
                    -net_proceeds,
                    ccy,
                    format!("Net disposal cost outflow — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if asset.accumulated_depreciation > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    accounts::ACCUMULATED_DEPRECIATION,
                    asset.accumulated_depreciation,
                    ccy,
                    format!("Clear accumulated depreciation — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if asset.cost_basis > Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    asset.asset_account.clone(),
                    asset.cost_basis,
                    ccy,
                    format!("Remove cost basis — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if total_gain_loss > Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
                    total_gain_loss,
                    ccy,
                    format!("{classification} — {}", asset.name),
                )
                .with_dimensions(dims),
            );
        } else if total_gain_loss < Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
                    -total_gain_loss,
                    ccy,
                    format!("{classification} — {}", asset.name),
                )
                .with_dimensions(dims),
            );
        }

        if !je_lines.is_empty() {
            let entry = JournalEntry {
                id: format!("FA-DISP-{did}"),
                company: ws.company().clone(),
                posting_date: req.disposal_date,
                document_date: req.disposal_date,
                period: FiscalPeriod::from_date(req.disposal_date),
                reference: format!("FA-DISP:{}:{}", asset.asset_id, did),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            let engine = build_finance_engine(ws)?;
            let posted = engine.post_journal(ws.store(), &actor, entry)?;
            journal_entry_id = Some(posted.entry.id);
        }
    }

    let record = AssetDisposalRecord {
        disposal_id: did.to_string(),
        asset_id: asset.asset_id.clone(),
        asset_name: asset.name.clone(),
        livestock_class: asset.livestock_class,
        in_service_date: asset.in_service_date,
        disposal_date: req.disposal_date,
        holding_months,
        is_long_term_1231,
        cost_basis: asset.cost_basis,
        accumulated_depreciation: asset.accumulated_depreciation,
        adjusted_basis,
        sale_proceeds,
        disposal_costs,
        net_proceeds,
        total_gain_loss,
        section_1245_recapture: sec1245,
        section_1231_gain_loss: sec1231,
        ordinary_gain_loss: ordinary,
        form_4797_part: part,
        form_classification: classification,
        journal_entry_id,
        notes: req.notes.trim().to_string(),
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        &asset.asset_id,
        "books.fixed_asset_disposed",
        serde_json::to_value(&record)?,
    )
    .with_occurred_at(date_to_utc(req.disposal_date));
    ws.store().append(&[ev])?;
    Ok(record)
}

/// Lists all registered fixed assets and livestock basis lots with live depreciation & disposal state.
pub fn list_fixed_assets(ws: &BooksWorkspace) -> ErpResult<Vec<FixedAsset>> {
    let mut reg_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        ..Default::default()
    })?;
    reg_events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, FixedAsset> = BTreeMap::new();
    let mut disposals: BTreeMap<String, AssetDisposalRecord> = BTreeMap::new();
    for ev in reg_events {
        match ev.event_type.as_str() {
            "books.fixed_asset_registered" => {
                let p: FixedAssetRegisteredPayload = serde_json::from_value(ev.payload)?;
                map.insert(
                    p.asset_id.clone(),
                    FixedAsset {
                        asset_id: p.asset_id,
                        name: p.name,
                        category: p.category,
                        in_service_date: p.in_service_date,
                        cost_basis: p.cost_basis,
                        salvage_value: p.salvage_value,
                        method: p.method,
                        useful_life_months: p.useful_life_months,
                        section_179_election: p.section_179_election,
                        livestock_class: p.livestock_class,
                        asset_account: p.asset_account,
                        enterprise_tag: p.enterprise_tag,
                        serial_or_vin: p.serial_or_vin,
                        notes: p.notes,
                        accumulated_depreciation: Decimal::ZERO,
                        net_book_value: p.cost_basis,
                        depreciated_tax_years: vec![],
                        status: "active".to_string(),
                        acquisition_journal_id: p.acquisition_journal_id,
                        disposal: None,
                    },
                );
            }
            "books.fixed_asset_disposed" => {
                let d: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
                disposals.insert(d.asset_id.clone(), d);
            }
            _ => {}
        }
    }

    let mut depr_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    depr_events.sort_by_key(|ev| ev.seq);

    for ev in depr_events {
        let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
        for line in run.lines {
            if let Some(asset) = map.get_mut(&line.asset_id) {
                asset.accumulated_depreciation += line.total_depreciation;
                if !asset.depreciated_tax_years.contains(&run.tax_year) {
                    asset.depreciated_tax_years.push(run.tax_year);
                }
            }
        }
    }

    for asset in map.values_mut() {
        asset.depreciated_tax_years.sort();
        if let Some(d) = disposals.remove(&asset.asset_id) {
            asset.status = "disposed".to_string();
            asset.net_book_value = Decimal::ZERO;
            asset.disposal = Some(d);
        } else {
            asset.net_book_value =
                round_ccy(asset.cost_basis - asset.accumulated_depreciation, ws.currency());
        }
    }

    Ok(map.into_values().collect())
}

/// Builds a full annual fixed asset, Form 4562 depreciation, and Form 4797 disposition schedule
/// for `tax_year`.
pub fn fixed_asset_schedule(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<FixedAssetSchedule> {
    let assets = list_fixed_assets(ws)?;

    // Collect posted depreciation per `(asset_id, year)` so prior vs current-year amounts are exact.
    let mut posted_by_asset_year: BTreeMap<(String, i32), Decimal> = BTreeMap::new();
    let depr_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    for ev in depr_events {
        let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
        for line in run.lines {
            *posted_by_asset_year
                .entry((line.asset_id, run.tax_year))
                .or_insert(Decimal::ZERO) += line.total_depreciation;
        }
    }

    let ccy = ws.currency();
    let mut rows = Vec::new();
    let mut form_4797_disposals = Vec::new();
    let mut total_cost = Decimal::ZERO;
    let mut total_cy_depr = Decimal::ZERO;
    let mut total_accum = Decimal::ZERO;
    let mut total_nbv = Decimal::ZERO;
    let mut total_1245 = Decimal::ZERO;
    let mut total_1231 = Decimal::ZERO;
    let mut total_ord = Decimal::ZERO;

    for asset in assets {
        if asset.in_service_date.year() > tax_year {
            continue;
        }
        let disp_year = asset.disposal.as_ref().map(|d| d.disposal_date.year());
        if disp_year.is_some_and(|dy| dy < tax_year) {
            continue;
        }

        let beg_accum: Decimal = posted_by_asset_year
            .iter()
            .filter(|((aid, yr), _)| aid == &asset.asset_id && *yr < tax_year)
            .map(|(_, amt)| *amt)
            .sum();

        let (cy_depr, cy_posted) = match posted_by_asset_year.get(&(asset.asset_id.clone(), tax_year))
        {
            Some(posted_amt) => (*posted_amt, true),
            None => {
                let (s179, reg, _) =
                    compute_asset_year_depreciation(&asset, tax_year, beg_accum, disp_year, ccy);
                (round_ccy(s179 + reg, ccy), false)
            }
        };

        let end_accum = round_ccy(beg_accum + cy_depr, ccy);
        let adj_basis = round_ccy(asset.cost_basis - end_accum, ccy);
        let disposed_this_year = disp_year == Some(tax_year);

        if let Some(d) = asset.disposal.clone()
            && disposed_this_year
        {
            total_1245 += d.section_1245_recapture;
            total_1231 += d.section_1231_gain_loss;
            total_ord += d.ordinary_gain_loss;
            form_4797_disposals.push(d);
        }

        if !disposed_this_year {
            total_cost += asset.cost_basis;
            total_accum += end_accum;
            total_nbv += adj_basis;
        }
        total_cy_depr += cy_depr;

        rows.push(FixedAssetScheduleRow {
            asset_id: asset.asset_id,
            name: asset.name,
            category: asset.category,
            in_service_date: asset.in_service_date,
            method: asset.method,
            livestock_class: asset.livestock_class,
            enterprise_tag: asset.enterprise_tag,
            cost_basis: asset.cost_basis,
            salvage_value: asset.salvage_value,
            beginning_accumulated_depreciation: round_ccy(beg_accum, ccy),
            current_year_depreciation: cy_depr,
            current_year_posted: cy_posted,
            ending_accumulated_depreciation: end_accum,
            adjusted_tax_basis: if disposed_this_year {
                Decimal::ZERO
            } else {
                adj_basis
            },
            status: if disposed_this_year {
                "disposed".to_string()
            } else {
                "active".to_string()
            },
        });
    }

    Ok(FixedAssetSchedule {
        tax_year,
        rows,
        form_4797_disposals,
        total_cost_basis: round_ccy(total_cost, ccy),
        total_current_year_depreciation: round_ccy(total_cy_depr, ccy),
        total_accumulated_depreciation: round_ccy(total_accum, ccy),
        total_net_book_value: round_ccy(total_nbv, ccy),
        total_section_1245_recapture: round_ccy(total_1245, ccy),
        total_section_1231_gain_loss: round_ccy(total_1231, ccy),
        total_ordinary_gain_loss: round_ccy(total_ord, ccy),
    })
}

// ============================================================================
// 2. Loan & Operating LOC Amortization Subledger
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoanKind {
    TermLoan,
    OperatingLoc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentFrequency {
    #[default]
    Monthly,
    Quarterly,
    SemiAnnual,
    Annual,
}

impl PaymentFrequency {
    pub fn periods_per_year(self) -> u32 {
        match self {
            Self::Monthly => 12,
            Self::Quarterly => 4,
            Self::SemiAnnual => 2,
            Self::Annual => 1,
        }
    }

    pub fn months_per_period(self) -> u32 {
        12 / self.periods_per_year()
    }
}

/// Request to register a Term Loan (`2500`) or Operating Line of Credit (`2310`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterLoanRequest {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    /// Optional explicit liability account (defaults to `2500` for `TermLoan`, `2310` for `OperatingLoc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liability_account: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub original_principal: Decimal,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub credit_limit: Option<Decimal>,
    /// Annual Percentage Rate in percentage points (e.g. `7.25` for 7.25% APR).
    #[serde(alias = "apr", deserialize_with = "de_decimal_flex")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    #[serde(default)]
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    /// Optional proceeds account (e.g. `1100` Bank or `1500` Fixed Assets) to post an origination
    /// financing journal (`Dr proceeds_account / Cr liability_account`) automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proceeds_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Live loan / operating LOC subledger record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanRecord {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    pub liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_principal_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_drawn: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_principal_paid: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_interest_paid: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origination_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    pub notes: String,
    pub status: String,
}

/// Request to record an Operating LOC / credit line draw (`Dr 1100 Bank / Cr 2310 Operating LOC`),
/// tagged as financing so Cash-Basis P&L NEVER counts borrowed cash as income.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanDrawRequest {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default = "default_checking_acct")]
    pub deposit_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanDrawRecord {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub deposit_account: AccountCode,
    pub liability_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub resulting_principal_balance: Decimal,
    pub memo: String,
}

/// Request to record a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) and
/// Interest (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanPaymentRequest {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    /// Optional total payment amount (used to auto-split principal & interest when explicit
    /// `principal_amount`/`interest_amount` are omitted).
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub total_payment: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub principal_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub interest_amount: Option<Decimal>,
    /// When auto-splitting `total_payment`, if `true` calculates Actual/365 accrued interest from
    /// last activity date instead of standard `APR / periods_per_year`.
    #[serde(default)]
    pub use_actual_365_interest: bool,
    #[serde(default = "default_checking_acct")]
    pub pay_from_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanPaymentRecord {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    pub liability_account: AccountCode,
    pub pay_from_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_principal_balance: Decimal,
    pub memo: String,
}

/// One row of a level-payment loan amortization schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmortizationRow {
    pub period_number: u32,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scheduled_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_interest: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LoanRegisteredPayload {
    loan_id: String,
    loan_kind: LoanKind,
    lender_name: String,
    liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    apr_percent: Decimal,
    origination_date: NaiveDate,
    maturity_date: NaiveDate,
    payment_frequency: PaymentFrequency,
    term_periods: Option<u32>,
    origination_journal_id: Option<String>,
    enterprise_tag: Option<String>,
    notes: String,
}

/// Registers a Term Loan (`2500`) or Operating Line of Credit (`2310`) in the vault (idempotent by `loan_id`).
pub fn register_loan(ws: &BooksWorkspace, req: RegisterLoanRequest) -> ErpResult<LoanRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.register")?;
    let lid = req.loan_id.trim();
    if lid.is_empty() {
        return Err(ErpError::Validation("loan_id must not be empty".into()));
    }
    if req.lender_name.trim().is_empty() {
        return Err(ErpError::Validation("lender_name must not be empty".into()));
    }
    if req.maturity_date < req.origination_date {
        return Err(ErpError::Validation(
            "maturity_date cannot precede origination_date".into(),
        ));
    }

    if let Some(existing) = list_loans(ws)?.into_iter().find(|l| l.loan_id == lid) {
        return Ok(existing);
    }

    let ccy = ws.currency();
    let original_principal = round_ccy(req.original_principal, ccy);
    if original_principal < Decimal::ZERO {
        return Err(ErpError::Validation(
            "original_principal cannot be negative".into(),
        ));
    }
    if req.loan_kind == LoanKind::TermLoan && original_principal <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "TermLoan requires positive original_principal".into(),
        ));
    }
    if req.apr_percent < Decimal::ZERO {
        return Err(ErpError::Validation("apr_percent cannot be negative".into()));
    }
    let credit_limit = req.credit_limit.map(|v| round_ccy(v, ccy));
    if let Some(limit) = credit_limit {
        if limit < original_principal {
            return Err(ErpError::Validation(format!(
                "credit_limit ({limit}) cannot be less than original_principal ({original_principal})"
            )));
        }
    }

    let liab_code_str = req
        .liability_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match req.loan_kind {
            LoanKind::TermLoan => accounts::LOANS_PAYABLE,
            LoanKind::OperatingLoc => accounts::OPERATING_LOC,
        });

    match liab_code_str {
        accounts::LOANS_PAYABLE => ensure_system_books_account(
            ws,
            &req.sign_off,
            accounts::LOANS_PAYABLE,
            "Notes & Loans Payable",
            AccountType::Liability,
            AccountRole::Other,
            Some("Balance Sheet Term Debt"),
        )?,
        accounts::OPERATING_LOC => ensure_system_books_account(
            ws,
            &req.sign_off,
            accounts::OPERATING_LOC,
            "Operating Line of Credit",
            AccountType::Liability,
            AccountRole::Other,
            Some("Balance Sheet Revolving Operating LOC"),
        )?,
        _ => {}
    }

    let catalog = load_accounts_catalog(ws)?;
    let liab_acct = require_active_account(&catalog, liab_code_str)?;
    if liab_acct.account_type != AccountType::Liability {
        return Err(ErpError::Validation(format!(
            "loan liability_account '{}' must be a Liability account",
            liab_acct.code.as_str()
        )));
    }

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut orig_je_id = None;
    if let Some(ref proc_code) = req
        .proceeds_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && original_principal > Decimal::ZERO
    {
        let proc_acct = require_active_account(&catalog, proc_code)?;
        let mut dims = DimensionTags::new()
            .with_class("financing")
            .with_tax_line_hint("Non-taxable loan origination proceeds (Balance Sheet financing)")
            .with_custom("cash_flow_activity", "financing")
            .with_custom("financing_non_income", "true")
            .with_custom("loan_id", lid);
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Loan origination {} — {}", lid, req.lender_name.trim());
        let entry = JournalEntry {
            id: format!("LOAN-ORIG-{lid}"),
            company: ws.company().clone(),
            posting_date: req.origination_date,
            document_date: req.origination_date,
            period: FiscalPeriod::from_date(req.origination_date),
            reference: format!("LOAN-ORIG:{lid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(proc_acct.code, original_principal, ccy, memo.clone())
                    .with_dimensions(dims.clone()),
                JournalLine::credit(liab_acct.code.clone(), original_principal, ccy, memo)
                    .with_dimensions(dims),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        orig_je_id = Some(posted.entry.id);
    }

    let payload = LoanRegisteredPayload {
        loan_id: lid.to_string(),
        loan_kind: req.loan_kind,
        lender_name: req.lender_name.trim().to_string(),
        liability_account: liab_acct.code.clone(),
        original_principal,
        credit_limit,
        apr_percent: req.apr_percent,
        origination_date: req.origination_date,
        maturity_date: req.maturity_date,
        payment_frequency: req.payment_frequency,
        term_periods: req.term_periods,
        origination_journal_id: orig_je_id.clone(),
        enterprise_tag: ent_tag.clone(),
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        lid,
        "books.loan_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.origination_date));
    ws.store().append(&[ev])?;

    Ok(LoanRecord {
        loan_id: payload.loan_id,
        loan_kind: payload.loan_kind,
        lender_name: payload.lender_name,
        liability_account: payload.liability_account,
        original_principal: payload.original_principal,
        credit_limit: payload.credit_limit,
        apr_percent: payload.apr_percent,
        origination_date: payload.origination_date,
        maturity_date: payload.maturity_date,
        payment_frequency: payload.payment_frequency,
        term_periods: payload.term_periods,
        current_principal_balance: payload.original_principal,
        total_drawn: payload.original_principal,
        total_principal_paid: Decimal::ZERO,
        total_interest_paid: Decimal::ZERO,
        last_activity_date: Some(payload.origination_date),
        origination_journal_id: payload.origination_journal_id,
        enterprise_tag: payload.enterprise_tag,
        notes: payload.notes,
        status: "active".to_string(),
    })
}

/// Records an Operating LOC / loan draw (`Dr 1100 Bank / Cr 2310 Operating LOC`), explicitly tagged
/// with financing dimensions (`class = "financing"`, `cash_flow_activity = "financing"`,
/// `financing_non_income = "true"`) so Cash-Basis P&L never mistakes borrowed cash for revenue.
pub fn record_loan_draw(ws: &BooksWorkspace, req: RecordLoanDrawRequest) -> ErpResult<LoanDrawRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.draw")?;
    let did = req.draw_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("draw_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_drawn".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: LoanDrawRecord = serde_json::from_value(ev.payload)?;
        if rec.draw_id == did {
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;

    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation("loan draw amount must be positive".into()));
    }
    let resulting_balance = round_ccy(loan.current_principal_balance + amount, ccy);
    if let Some(limit) = loan.credit_limit
        && resulting_balance > limit
    {
        return Err(ErpError::Validation(format!(
            "loan draw of {amount} would push balance ({resulting_balance}) over credit_limit ({limit})"
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let dep_acct = require_active_account(&catalog, &req.deposit_account)?;

    let mut dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-taxable Operating LOC / loan draw (Balance Sheet financing)")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("financing_non_income", "true")
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        dims = dims.with_enterprise(ent.clone());
    }

    let memo = if req.memo.trim().is_empty() {
        format!("Operating LOC draw {} — {}", did, loan.lender_name)
    } else {
        req.memo.trim().to_string()
    };

    let je_id = format!("LOAN-DRAW-{did}");
    let entry = JournalEntry {
        id: je_id,
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-DRAW:{}:{}", loan.loan_id, did),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(dep_acct.code.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims.clone()),
            JournalLine::credit(loan.liability_account.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let rec = LoanDrawRecord {
        draw_id: did.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        amount,
        deposit_account: dep_acct.code,
        liability_account: loan.liability_account,
        journal_entry_id: posted.entry.id,
        resulting_principal_balance: resulting_balance,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        &loan.loan_id,
        "books.loan_drawn",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Records a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) + Interest
/// (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
/// Accepts explicit `principal_amount`/`interest_amount` OR auto-splits `total_payment` by APR.
pub fn record_loan_payment(
    ws: &BooksWorkspace,
    req: RecordLoanPaymentRequest,
) -> ErpResult<LoanPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.pay")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
        if rec.payment_id == pid {
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;

    let ccy = ws.currency();
    let (principal, interest) = match (req.principal_amount, req.interest_amount, req.total_payment)
    {
        (Some(p), Some(i), opt_tot) => {
            let p = round_ccy(p, ccy);
            let i = round_ccy(i, ccy);
            if p < Decimal::ZERO || i < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "principal_amount and interest_amount cannot be negative".into(),
                ));
            }
            if let Some(t) = opt_tot {
                let t = round_ccy(t, ccy);
                if t != p + i {
                    return Err(ErpError::Validation(format!(
                        "total_payment ({t}) != principal_amount ({p}) + interest_amount ({i})"
                    )));
                }
            }
            (p, i)
        }
        (None, None, Some(tot)) => {
            let tot = round_ccy(tot, ccy);
            if tot <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "total_payment must be positive".into(),
                ));
            }
            let rate = loan.apr_percent / Decimal::from(100);
            let computed_interest = if req.use_actual_365_interest {
                let anchor = loan.last_activity_date.unwrap_or(loan.origination_date);
                let days = (req.date - anchor).num_days().max(0);
                round_ccy(
                    loan.current_principal_balance * rate * Decimal::from(days)
                        / Decimal::from(365),
                    ccy,
                )
            } else {
                let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
                round_ccy(loan.current_principal_balance * rate / ppy, ccy)
            };
            let interest = computed_interest.min(tot);
            let principal = round_ccy(tot - interest, ccy);
            if principal > loan.current_principal_balance {
                return Err(ErpError::Validation(format!(
                    "computed principal payment ({principal}) exceeds current principal balance ({})",
                    loan.current_principal_balance
                )));
            }
            (principal, interest)
        }
        (Some(p), None, Some(tot)) => {
            let p = round_ccy(p, ccy);
            let tot = round_ccy(tot, ccy);
            if p < Decimal::ZERO || tot < p {
                return Err(ErpError::Validation(
                    "invalid principal_amount vs total_payment".into(),
                ));
            }
            (p, round_ccy(tot - p, ccy))
        }
        (None, Some(i), Some(tot)) => {
            let i = round_ccy(i, ccy);
            let tot = round_ccy(tot, ccy);
            if i < Decimal::ZERO || tot < i {
                return Err(ErpError::Validation(
                    "invalid interest_amount vs total_payment".into(),
                ));
            }
            (round_ccy(tot - i, ccy), i)
        }
        _ => {
            return Err(ErpError::Validation(
                "record_loan_payment requires either `total_payment` or both `principal_amount` and `interest_amount`".into(),
            ));
        }
    };

    let total_payment = round_ccy(principal + interest, ccy);
    if total_payment <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "loan payment total must be positive".into(),
        ));
    }
    if principal > loan.current_principal_balance {
        return Err(ErpError::Validation(format!(
            "principal_amount ({principal}) exceeds remaining principal balance ({})",
            loan.current_principal_balance
        )));
    }

    ensure_system_books_account(
        ws,
        &req.sign_off,
        accounts::INTEREST_EXPENSE,
        "Interest Expense",
        AccountType::Expense,
        AccountRole::Expense,
        Some("Schedule C Line 16 / Schedule F Line 21 Interest"),
    )?;

    let catalog = load_accounts_catalog(ws)?;
    let pay_acct = require_active_account(&catalog, &req.pay_from_account)?;

    let memo = if req.memo.trim().is_empty() {
        format!(
            "Loan payment {} — {} (P={}, I={})",
            pid, loan.lender_name, principal, interest
        )
    } else {
        req.memo.trim().to_string()
    };

    let mut princ_dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-deductible loan principal repayment")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("loan_id", &loan.loan_id);
    let mut int_dims = DimensionTags::new()
        .with_tax_line_hint("Schedule C Line 16 / Schedule F Line 21 Interest Expense")
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        princ_dims = princ_dims.with_enterprise(ent.clone());
        int_dims = int_dims.with_enterprise(ent.clone());
    }

    let mut je_lines = Vec::new();
    if principal > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                loan.liability_account.clone(),
                principal,
                ccy,
                format!("Principal repayment — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(princ_dims),
        );
    }
    if interest > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                accounts::INTEREST_EXPENSE,
                interest,
                ccy,
                format!("Interest expense — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(int_dims),
        );
    }
    je_lines.push(JournalLine::credit(
        pay_acct.code.clone(),
        total_payment,
        ccy,
        memo.clone(),
    ));

    let entry = JournalEntry {
        id: format!("LOAN-PAY-{pid}"),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-PAY:{}:{}", loan.loan_id, pid),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let remaining = round_ccy(loan.current_principal_balance - principal, ccy);
    let rec = LoanPaymentRecord {
        payment_id: pid.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        total_payment,
        principal_amount: principal,
        interest_amount: interest,
        liability_account: loan.liability_account,
        pay_from_account: pay_acct.code,
        journal_entry_id: posted.entry.id,
        remaining_principal_balance: remaining,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        &loan.loan_id,
        "books.loan_payment_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Computes an exact level-payment amortization schedule for a [`LoanRecord`], settling the
/// final payment to an exact `$0.00` ending balance with zero penny drift.
pub fn amortization_schedule(loan: &LoanRecord) -> ErpResult<Vec<AmortizationRow>> {
    let principal = if loan.original_principal > Decimal::ZERO {
        loan.original_principal
    } else {
        loan.current_principal_balance
    };
    if principal <= Decimal::ZERO {
        return Ok(vec![]);
    }

    let months_per_period = loan.payment_frequency.months_per_period();
    let total_months = full_months_between(loan.origination_date, loan.maturity_date).max(1) as u32;
    let n = loan
        .term_periods
        .filter(|&t| t > 0)
        .unwrap_or_else(|| total_months.div_ceil(months_per_period).max(1));

    let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
    let periodic_rate = loan.apr_percent / Decimal::from(100) / ppy;

    let level_payment = if periodic_rate.is_zero() {
        round_ccy(principal / Decimal::from(n), Currency::USD)
    } else {
        let p_f = principal
            .to_string()
            .parse::<f64>()
            .map_err(|e| ErpError::Validation(format!("invalid principal decimal: {e}")))?;
        let r_f = periodic_rate
            .to_string()
            .parse::<f64>()
            .map_err(|e| ErpError::Validation(format!("invalid rate decimal: {e}")))?;
        let denom = 1.0 - (1.0 + r_f).powi(-(n as i32));
        let pmt_f = if denom.abs() < 1e-12 {
            p_f / (n as f64)
        } else {
            p_f * r_f / denom
        };
        Decimal::from_str_exact(&format!("{pmt_f:.2}"))
            .or_else(|_| Decimal::try_from(pmt_f).map(|d| round_ccy(d, Currency::USD)))
            .map_err(|e| ErpError::Validation(format!("failed to compute scheduled payment: {e}")))?
    };

    let mut rows = Vec::with_capacity(n as usize);
    let mut balance = round_ccy(principal, Currency::USD);
    let mut cum_interest = Decimal::ZERO;

    for period in 1..=n {
        if balance <= Decimal::ZERO {
            break;
        }
        let due_date = add_months(loan.origination_date, period * months_per_period);
        let interest = round_ccy(balance * periodic_rate, Currency::USD);
        let (principal_part, sched_pmt) = if period == n {
            (balance, round_ccy(balance + interest, Currency::USD))
        } else {
            let p = (level_payment - interest).max(Decimal::ZERO).min(balance);
            (p, round_ccy(p + interest, Currency::USD))
        };
        let ending = round_ccy(balance - principal_part, Currency::USD);
        cum_interest = round_ccy(cum_interest + interest, Currency::USD);

        rows.push(AmortizationRow {
            period_number: period,
            due_date,
            beginning_balance: balance,
            scheduled_payment: sched_pmt,
            principal_amount: principal_part,
            interest_amount: interest,
            ending_balance: ending,
            cumulative_interest: cum_interest,
        });
        balance = ending;
    }

    Ok(rows)
}

/// Lists all registered loans and Operating LOCs with live drawn/paid balances.
pub fn list_loans(ws: &BooksWorkspace) -> ErpResult<Vec<LoanRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let ccy = ws.currency();
    let mut map: BTreeMap<String, LoanRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.loan_registered" => {
                let p: LoanRegisteredPayload = serde_json::from_value(ev.payload)?;
                map.insert(
                    p.loan_id.clone(),
                    LoanRecord {
                        loan_id: p.loan_id,
                        loan_kind: p.loan_kind,
                        lender_name: p.lender_name,
                        liability_account: p.liability_account,
                        original_principal: p.original_principal,
                        credit_limit: p.credit_limit,
                        apr_percent: p.apr_percent,
                        origination_date: p.origination_date,
                        maturity_date: p.maturity_date,
                        payment_frequency: p.payment_frequency,
                        term_periods: p.term_periods,
                        current_principal_balance: p.original_principal,
                        total_drawn: p.original_principal,
                        total_principal_paid: Decimal::ZERO,
                        total_interest_paid: Decimal::ZERO,
                        last_activity_date: Some(p.origination_date),
                        origination_journal_id: p.origination_journal_id,
                        enterprise_tag: p.enterprise_tag,
                        notes: p.notes,
                        status: "active".to_string(),
                    },
                );
            }
            "books.loan_drawn" => {
                let d: LoanDrawRecord = serde_json::from_value(ev.payload)?;
                if let Some(loan) = map.get_mut(&d.loan_id) {
                    loan.total_drawn = round_ccy(loan.total_drawn + d.amount, ccy);
                    loan.current_principal_balance =
                        round_ccy(loan.current_principal_balance + d.amount, ccy);
                    loan.last_activity_date = Some(d.date);
                    loan.status = "active".to_string();
                }
            }
            "books.loan_payment_recorded" => {
                let p: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
                if let Some(loan) = map.get_mut(&p.loan_id) {
                    loan.total_principal_paid =
                        round_ccy(loan.total_principal_paid + p.principal_amount, ccy);
                    loan.total_interest_paid =
                        round_ccy(loan.total_interest_paid + p.interest_amount, ccy);
                    loan.current_principal_balance =
                        round_ccy(loan.current_principal_balance - p.principal_amount, ccy)
                            .max(Decimal::ZERO);
                    loan.last_activity_date = Some(p.date);
                    if loan.loan_kind == LoanKind::TermLoan
                        && loan.current_principal_balance.is_zero()
                    {
                        loan.status = "paid_off".to_string();
                    }
                }
            }
            _ => {}
        }
    }

    Ok(map.into_values().collect())
}

// ============================================================================
// 3. IRS 1099-NEC & 1099-MISC (Box 1 Rent) Vendor Tracker
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VendorEntityType {
    Individual,
    SoleProp,
    Partnership,
    Llc,
    SCorp,
    CCorp,
}

impl VendorEntityType {
    pub fn is_corporate_exempt_default(self) -> bool {
        matches!(self, Self::SCorp | Self::CCorp)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form1099Type {
    /// Form 1099-NEC Box 1 (Nonemployee Compensation: custom harvesters, arborists, freelancers).
    Nec,
    /// Form 1099-MISC Box 1 (Rents: cash-rent landlords, equipment/shop leases).
    MiscRent,
}

impl Form1099Type {
    pub fn box_label(self) -> &'static str {
        match self {
            Self::Nec => "Form 1099-NEC Box 1 (Nonemployee Compensation)",
            Self::MiscRent => "Form 1099-MISC Box 1 (Rents)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentChannel {
    Check,
    Ach,
    Cash,
    Wire,
    /// Excluded from 1099-NEC/MISC under IRC § 6050W (reported on Form 1099-K by card issuer).
    CreditCard,
    /// PayPal / Stripe / Venmo / Square PSE: excluded under IRC § 6050W (Form 1099-K).
    ThirdPartyNetwork,
}

impl PaymentChannel {
    pub fn is_1099_k_excluded(self) -> bool {
        matches!(self, Self::CreditCard | Self::ThirdPartyNetwork)
    }
}

/// Request to create or update a vendor's W-9 / 1099 tax profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertVendorTaxProfileRequest {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    #[serde(default = "default_true_flag")]
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    /// IRS § 6045(f) / § 6041 exception: attorneys and medical providers are 1099-reportable
    /// even when organized as a C-Corp or S-Corp.
    #[serde(default)]
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default)]
    pub w9_on_file: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorTaxProfile {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub w9_on_file: bool,
}

impl VendorTaxProfile {
    pub fn is_exempt_corporate_entity(&self) -> bool {
        self.entity_type.is_corporate_exempt_default() && !self.is_attorney_or_medical
    }
}

/// Request to record a direct vendor disbursement (e.g., cash-rent landlord check or contractor
/// ACH/card payment) posting a balanced expense journal and tracking payment channel for 1099s.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordVendorPaymentRequest {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: String,
    #[serde(default = "default_checking_acct")]
    pub paid_from_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorPaymentRecord {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: AccountCode,
    pub paid_from_account: AccountCode,
    pub journal_entry_id: String,
    pub memo: String,
}

/// Per-vendor aggregated 1099 line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vendor1099Line {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub form_1099_type: Form1099Type,
    pub box_label: String,
    pub is_attorney_or_medical: bool,
    pub w9_on_file: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub reportable_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_or_pse_amount: Decimal,
    pub payment_count: usize,
    pub meets_threshold: bool,
    pub reportable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_reason: Option<String>,
}

/// Complete IRS 1099-NEC & 1099-MISC Box 1 annual summary for `tax_year`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099Summary {
    pub tax_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub reporting_threshold: Decimal,
    /// Eligible vendors `>= $600.00` reportable on Form 1099-NEC Box 1.
    pub nec_vendors: Vec<Vendor1099Line>,
    /// Eligible vendors `>= $600.00` reportable on Form 1099-MISC Box 1 (Rents).
    pub misc_rent_vendors: Vec<Vendor1099Line>,
    /// Tracked eligible vendors whose cash/check/ACH payments stayed below `$600.00`.
    pub below_threshold_vendors: Vec<Vendor1099Line>,
    /// C-Corp / S-Corp vendors excluded under IRS corporate exemption (non-attorney/non-medical).
    pub excluded_corporate_vendors: Vec<Vendor1099Line>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_1099k_total: Decimal,
    pub compliance_note: String,
}

/// Persists or updates a vendor's W-9 / 1099 tax profile (`books.vendor_tax_profile_upserted`).
pub fn upsert_vendor_tax_profile(
    ws: &BooksWorkspace,
    req: UpsertVendorTaxProfileRequest,
) -> ErpResult<VendorTaxProfile> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.tax_profile.upsert")?;
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }
    if req.legal_name.trim().is_empty() {
        return Err(ErpError::Validation("legal_name must not be empty".into()));
    }

    let profile = VendorTaxProfile {
        vendor_id: vid.to_string(),
        legal_name: req.legal_name.trim().to_string(),
        tin_or_ein: req.tin_or_ein.trim().to_string(),
        entity_type: req.entity_type,
        track_1099: req.track_1099,
        form_1099_type: req.form_1099_type,
        is_attorney_or_medical: req.is_attorney_or_medical,
        address: req
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        w9_on_file: req.w9_on_file,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_tax_profile",
        vid,
        "books.vendor_tax_profile_upserted",
        serde_json::to_value(&profile)?,
    );
    ws.store().append(&[ev])?;
    Ok(profile)
}

/// Lists all persisted vendor W-9 / 1099 tax profiles (latest state per `vendor_id`).
pub fn list_vendor_tax_profiles(ws: &BooksWorkspace) -> ErpResult<Vec<VendorTaxProfile>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_tax_profile".to_string()),
        event_type: Some("books.vendor_tax_profile_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, VendorTaxProfile> = BTreeMap::new();
    for ev in events {
        let p: VendorTaxProfile = serde_json::from_value(ev.payload)?;
        map.insert(p.vendor_id.clone(), p);
    }
    Ok(map.into_values().collect())
}

/// Records a direct vendor payment (check, ACH, cash, wire, credit card, or PayPal/Stripe PSE)
/// posting a balanced expense journal (`Dr expense_account / Cr paid_from_account`) and logging
/// the exact payment channel for IRS 1099-NEC / 1099-MISC aggregation. Idempotent by `payment_id`.
pub fn record_vendor_1099_payment(
    ws: &BooksWorkspace,
    req: RecordVendorPaymentRequest,
) -> ErpResult<VendorPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.payment.record")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        aggregate_id: Some(pid.to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        return Ok(serde_json::from_value(ev.payload)?);
    }

    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "vendor payment amount must be positive".into(),
        ));
    }

    let catalog = load_accounts_catalog(ws)?;
    let exp_acct = require_active_account(&catalog, &req.expense_account)?;
    let pay_acct = require_active_account(&catalog, &req.paid_from_account)?;

    let je_id = format!("VPAY-{pid}");
    let mut dims = DimensionTags::new()
        .with_custom("vendor_id", vid)
        .with_custom("payment_channel", format!("{:?}", req.payment_channel));
    if let Some(ref ent) = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        dims = dims.with_enterprise(*ent);
    }
    let memo = if req.memo.trim().is_empty() {
        format!("Vendor payment {} to {}", pid, vid)
    } else {
        req.memo.trim().to_string()
    };

    let posted_je_id = if let Some(existing_je) = find_existing_journal(ws, &je_id)? {
        existing_je.entry.id
    } else {
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("VPAY:{vid}:{pid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(exp_acct.code.clone(), amount, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(pay_acct.code.clone(), amount, ccy, memo.clone()),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        engine.post_journal(ws.store(), &actor, entry)?.entry.id
    };

    let rec = VendorPaymentRecord {
        payment_id: pid.to_string(),
        vendor_id: vid.to_string(),
        date: req.date,
        amount,
        payment_channel: req.payment_channel,
        expense_account: exp_acct.code,
        paid_from_account: pay_acct.code,
        journal_entry_id: posted_je_id,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_payment",
        pid,
        "books.vendor_payment_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Aggregates all unreversed vendor payments in `tax_year` across AP bill settlements, direct
/// 1099 vendor payments, check register disbursements, and approved receipts, strictly excluding
/// credit card & PayPal/Stripe/Venmo/Square 1099-K payments (IRC § 6050W) and excluding C-Corp /
/// S-Corp entities unless `is_attorney_or_medical == true` (IRC § 6045(f)).
///
/// Flags every eligible vendor with `>= $600.00` in reportable cash/check/ACH/wire payments into
/// separate `nec_vendors` (`Form 1099-NEC Box 1`) and `misc_rent_vendors` (`Form 1099-MISC Box 1`)
/// buckets.
pub fn compute_1099_summary(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<Form1099Summary> {
    let profiles = list_vendor_tax_profiles(ws)?;
    let profile_by_id: BTreeMap<String, VendorTaxProfile> = profiles
        .iter()
        .map(|p| (p.vendor_id.to_ascii_uppercase(), p.clone()))
        .collect();
    let profile_id_by_name: BTreeMap<String, String> = profiles
        .iter()
        .map(|p| (p.legal_name.trim().to_ascii_lowercase(), p.vendor_id.clone()))
        .collect();

    let catalog = load_accounts_catalog(ws)?;

    // Build lookup of all posted journals & reversed journal IDs so voided/reversed entries are excluded
    // and we can inspect exact credited payment accounts & memos.
    let mut journals_by_id: BTreeMap<String, JournalEntry> = BTreeMap::new();
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let journal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        ..Default::default()
    })?;
    for ev in journal_events {
        match ev.event_type.as_str() {
            "journal.posted" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    journals_by_id.insert(je.id.clone(), je);
                }
            }
            "journal.reversed" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    if let Some(orig) = je.reverses_entry_id {
                        reversed_je_ids.insert(orig);
                    }
                }
            }
            _ => {}
        }
    }

    // Map `internal_bill_id` -> `vendor_id` from both `books.bill_recorded` and `ap.invoice_posted`.
    let mut bill_to_vendor: BTreeMap<String, (String, String)> = BTreeMap::new();
    let bill_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_bill".to_string()),
        event_type: Some("books.bill_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in bill_events {
        if let (Some(iid), Some(vid), Some(vname)) = (
            ev.payload.get("internal_bill_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_name").and_then(|v| v.as_str()),
        ) {
            bill_to_vendor.insert(iid.to_string(), (vid.to_string(), vname.to_string()));
        }
    }
    let ap_inv_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.invoice_posted".to_string()),
        ..Default::default()
    })?;
    for ev in ap_inv_events {
        if let (Some(iid), Some(tid), Some(cname)) = (
            ev.payload.get("invoice_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_tax_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_name").and_then(|v| v.as_str()),
        ) {
            bill_to_vendor
                .entry(iid.to_string())
                .or_insert_with(|| (tid.to_string(), cname.to_string()));
        }
    }

    #[derive(Default)]
    struct VendorTotals {
        reportable: Decimal,
        excluded_1099k: Decimal,
        payment_count: usize,
    }
    let mut totals_by_vendor: BTreeMap<String, VendorTotals> = BTreeMap::new();
    let mut counted_je_ids: BTreeSet<String> = BTreeSet::new();

    let resolve_profile_key = |vendor_id: &str, vendor_name: &str| -> Option<String> {
        let up = vendor_id.trim().to_ascii_uppercase();
        if profile_by_id.contains_key(&up) {
            return Some(up);
        }
        let low_name = vendor_name.trim().to_ascii_lowercase();
        if let Some(vid) = profile_id_by_name.get(&low_name) {
            return Some(vid.to_ascii_uppercase());
        }
        None
    };

    let is_account_1099k_excluded = |acct_code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(acct_code) {
            matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::ProcessorClearing
            )
        } else {
            matches!(
                acct_code.as_str(),
                accounts::CREDIT_CARD | accounts::PROCESSOR_CLEARING
            )
        }
    };

    // Source 1: Explicit 1099 direct vendor payments (`books.vendor_payment_recorded`).
    let vpay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in vpay_events {
        let rec: VendorPaymentRecord = serde_json::from_value(ev.payload)?;
        if rec.date.year() != tax_year || reversed_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        if !counted_je_ids.insert(rec.journal_entry_id.clone()) {
            continue;
        }
        let Some(pkey) = resolve_profile_key(&rec.vendor_id, "") else {
            continue;
        };
        let excluded_1099k = rec.payment_channel.is_1099_k_excluded()
            || is_account_1099k_excluded(&rec.paid_from_account)
            || text_indicates_1099k_processor(&rec.memo);
        let entry = totals_by_vendor.entry(pkey).or_default();
        if excluded_1099k {
            entry.excluded_1099k += rec.amount;
        } else {
            entry.reportable += rec.amount;
            entry.payment_count += 1;
        }
    }

    // Source 2: Canonical AP Bill Settlements (`ap.payment_posted`).
    let ap_pay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.payment_posted".to_string()),
        ..Default::default()
    })?;
    for ev in ap_pay_events {
        let Some(inv_id) = ev.payload.get("invoice_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(date_str) = ev.payload.get("settlement_date").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(pay_date) = NaiveDate::parse_from_str(date_str, "%Y-%m-%d") else {
            continue;
        };
        if pay_date.year() != tax_year || reversed_je_ids.contains(je_id) {
            continue;
        }
        if !counted_je_ids.insert(je_id.to_string()) {
            continue;
        }
        let amt = ev
            .payload
            .get("cash_functional_amount")
            .or_else(|| ev.payload.get("amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }

        let (vid, vname) = bill_to_vendor
            .get(inv_id)
            .cloned()
            .unwrap_or_else(|| (String::new(), String::new()));
        let Some(pkey) = resolve_profile_key(&vid, &vname) else {
            continue;
        };

        // Inspect posted JE to see if paid from Credit Card / Processor Clearing or PayPal/Stripe ref.
        let excluded_1099k = if let Some(je) = journals_by_id.get(je_id) {
            let credited_is_card_or_pse = je
                .lines
                .iter()
                .filter(|l| l.credit > Decimal::ZERO)
                .any(|l| is_account_1099k_excluded(&l.account));
            let text_is_pse = text_indicates_1099k_processor(&je.reference)
                || je
                    .lines
                    .iter()
                    .any(|l| text_indicates_1099k_processor(&l.memo));
            credited_is_card_or_pse || text_is_pse
        } else {
            false
        };

        let entry = totals_by_vendor.entry(pkey).or_default();
        if excluded_1099k {
            entry.excluded_1099k += amt;
        } else {
            entry.reportable += amt;
            entry.payment_count += 1;
        }
    }

    // Source 3: Written Checks (`books_check` events if present, excluding voided checks).
    let check_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_check".to_string()),
        ..Default::default()
    })?;
    let mut voided_check_ids: BTreeSet<String> = BTreeSet::new();
    for ev in &check_events {
        if ev.event_type == "books.check_voided" {
            voided_check_ids.insert(ev.aggregate_id.clone());
        }
    }
    for ev in check_events {
        if ev.event_type != "books.check_written" || voided_check_ids.contains(&ev.aggregate_id) {
            continue;
        }
        let je_id = ev
            .payload
            .get("journal_entry_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !je_id.is_empty() && (reversed_je_ids.contains(je_id) || !counted_je_ids.insert(je_id.to_string())) {
            continue;
        }
        let pay_date = ev
            .payload
            .get("date")
            .and_then(|v| v.as_str())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| ev.occurred_at.date_naive());
        if pay_date.year() != tax_year {
            continue;
        }
        let vid = ev
            .payload
            .get("payee_vendor_id")
            .or_else(|| ev.payload.get("vendor_id"))
            .or_else(|| ev.payload.get("payee_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let vname = ev
            .payload
            .get("payee_name")
            .or_else(|| ev.payload.get("payee"))
            .or_else(|| ev.payload.get("vendor_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let Some(pkey) = resolve_profile_key(vid, vname) else {
            continue;
        };
        let amt = ev
            .payload
            .get("amount")
            .or_else(|| ev.payload.get("total_amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }
        let entry = totals_by_vendor.entry(pkey).or_default();
        entry.reportable += amt;
        entry.payment_count += 1;
    }

    // Source 4: Approved receipts (`books.receipt_approved`) matching a tracked vendor profile.
    let rcpt_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_receipt_doc".to_string()),
        event_type: Some("books.receipt_approved".to_string()),
        ..Default::default()
    })?;
    for ev in rcpt_events {
        let Some(je_id) = ev.payload.get("linked_journal_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if reversed_je_ids.contains(je_id) || !counted_je_ids.insert(je_id.to_string()) {
            continue;
        }
        let Some(je) = journals_by_id.get(je_id) else {
            continue;
        };
        if je.posting_date.year() != tax_year {
            continue;
        }
        let extracted_vendor = ev
            .payload
            .get("extracted")
            .and_then(|e| e.get("vendor"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let Some(pkey) = resolve_profile_key("", extracted_vendor) else {
            continue;
        };
        let credit_lines: Vec<&JournalLine> =
            je.lines.iter().filter(|l| l.credit > Decimal::ZERO).collect();
        let total_amt: Decimal = credit_lines.iter().map(|l| l.functional_credit).sum();
        if total_amt <= Decimal::ZERO {
            continue;
        }
        let excluded_1099k = credit_lines
            .iter()
            .any(|l| is_account_1099k_excluded(&l.account))
            || credit_lines
                .iter()
                .any(|l| text_indicates_1099k_processor(&l.memo));
        let entry = totals_by_vendor.entry(pkey).or_default();
        if excluded_1099k {
            entry.excluded_1099k += total_amt;
        } else {
            entry.reportable += total_amt;
            entry.payment_count += 1;
        }
    }

    let threshold = Decimal::new(IRS_1099_THRESHOLD_CENTS, 2);
    let ccy = ws.currency();
    let mut nec_vendors = Vec::new();
    let mut misc_rent_vendors = Vec::new();
    let mut below_threshold_vendors = Vec::new();
    let mut excluded_corporate_vendors = Vec::new();
    let mut total_1099_nec = Decimal::ZERO;
    let mut total_1099_misc_rent = Decimal::ZERO;
    let mut excluded_card_1099k_total = Decimal::ZERO;

    for profile in profiles {
        let pkey = profile.vendor_id.to_ascii_uppercase();
        let agg = totals_by_vendor.remove(&pkey).unwrap_or_default();
        let reportable_amt = round_ccy(agg.reportable, ccy);
        let excluded_1099k = round_ccy(agg.excluded_1099k, ccy);
        excluded_card_1099k_total += excluded_1099k;

        if reportable_amt.is_zero() && excluded_1099k.is_zero() {
            continue;
        }

        let corp_exempt = profile.is_exempt_corporate_entity();
        let meets_threshold = reportable_amt >= threshold;
        let is_reportable = profile.track_1099 && !corp_exempt && meets_threshold;

        let exclusion_reason = if !profile.track_1099 {
            Some("Vendor profile has track_1099 = false".to_string())
        } else if corp_exempt {
            Some(format!(
                "Exempt corporate entity ({:?}; non-attorney/non-medical per IRC § 6041)",
                profile.entity_type
            ))
        } else if !meets_threshold {
            if excluded_1099k > Decimal::ZERO {
                Some(format!(
                    "Cash/check/ACH reportable total ({reportable_amt}) is below $600.00 threshold (${excluded_1099k} paid via credit card/PSE excluded under Form 1099-K / IRC § 6050W)"
                ))
            } else {
                Some(format!(
                    "Reportable total ({reportable_amt}) is below $600.00 IRS threshold"
                ))
            }
        } else {
            None
        };

        let line = Vendor1099Line {
            vendor_id: profile.vendor_id,
            legal_name: profile.legal_name,
            tin_or_ein: profile.tin_or_ein,
            entity_type: profile.entity_type,
            form_1099_type: profile.form_1099_type,
            box_label: profile.form_1099_type.box_label().to_string(),
            is_attorney_or_medical: profile.is_attorney_or_medical,
            w9_on_file: profile.w9_on_file,
            reportable_amount: reportable_amt,
            excluded_card_or_pse_amount: excluded_1099k,
            payment_count: agg.payment_count,
            meets_threshold,
            reportable: is_reportable,
            exclusion_reason,
        };

        if corp_exempt {
            excluded_corporate_vendors.push(line);
        } else if is_reportable {
            match line.form_1099_type {
                Form1099Type::Nec => {
                    total_1099_nec += line.reportable_amount;
                    nec_vendors.push(line);
                }
                Form1099Type::MiscRent => {
                    total_1099_misc_rent += line.reportable_amount;
                    misc_rent_vendors.push(line);
                }
            }
        } else if profile.track_1099 {
            below_threshold_vendors.push(line);
        }
    }

    Ok(Form1099Summary {
        tax_year,
        reporting_threshold: threshold,
        nec_vendors,
        misc_rent_vendors,
        below_threshold_vendors,
        excluded_corporate_vendors,
        total_1099_nec: round_ccy(total_1099_nec, ccy),
        total_1099_misc_rent: round_ccy(total_1099_misc_rent, ccy),
        excluded_card_1099k_total: round_ccy(excluded_card_1099k_total, ccy),
        compliance_note: "IRS 1099-NEC / 1099-MISC Box 1 summary ($600.00 threshold): includes cash, check, ACH, and wire payments; excludes credit card and third-party network (PayPal/Stripe/Venmo/Square) payments reported on Form 1099-K per IRC § 6050W; excludes C-Corp/S-Corp payees except attorney/medical services per IRC § 6045(f).".to_string(),
    })
}

fn text_indicates_1099k_processor(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("paypal")
        || low.contains("stripe")
        || low.contains("venmo")
        || low.contains("square")
        || low.contains("credit card")
        || low.contains("credit_card")
        || low.contains("1099-k")
}

fn full_months_between(start: NaiveDate, end: NaiveDate) -> i32 {
    if end < start {
        return 0;
    }
    let mut months = (end.year() - start.year()) * 12 + (end.month() as i32 - start.month() as i32);
    if end.day() < start.day() {
        months -= 1;
    }
    months.max(0)
}

fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
    let total = (date.year() as i64 * 12 + (date.month() as i64 - 1)) + months as i64;
    let year = (total / 12) as i32;
    let month = (total % 12) as u32 + 1;
    let max_day = days_in_month(year, month);
    NaiveDate::from_ymd_opt(year, month, date.day().min(max_day))
        .expect("valid calendar date")
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("valid month start");
    next.pred_opt().expect("valid prev day").day()
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use tempfile::TempDir;

    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::purchasing::{
        PayBillRequest, RecordBillRequest, pay_vendor_bill, record_vendor_bill,
    };
    use crate::vault::CreateCompanyRequest;

    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("derek")
    }

    fn new_vault() -> (TempDir, BooksWorkspace) {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("assets-loans-vault"),
            CreateCompanyRequest {
                company_code: "VOSS01".into(),
                legal_name: "Voss Grain & Cattle LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("47-8877665".into()),
                street: None,
                city: Some("Wahoo".into()),
                state: Some("NE".into()),
                postal_code: Some("68066".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2024, 1, 1),
                memo: "Opening balance".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("500000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("500000.00"),
                        side: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        (tmp, ws)
    }

    #[test]
    fn macrs_tables_sum_to_exact_100_percent() {
        for table in [MACRS_5_HY, MACRS_7_HY, MACRS_10_HY, MACRS_15_HY, MACRS_20_HY] {
            let sum: Decimal = table.iter().map(|s| dec(s)).sum();
            assert_eq!(sum, Decimal::ONE, "MACRS table must sum to exactly 1.0");
        }
    }

    #[test]
    fn fixed_assets_macrs7_combine_tradein_sec1245_and_raised_vs_purchased_breeding_cattle() {
        let (_tmp, ws) = new_vault();

        // 1. John Deere Combine: $300,000, 7-yr MACRS placed in service 2024-03-15
        let combine = register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "COMBINE-S780".into(),
                name: "John Deere S780 Combine".into(),
                category: "farm_machinery".into(),
                in_service_date: d(2024, 3, 15),
                cost_basis: dec("300000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("grain".into()),
                serial_or_vin: Some("1H0S780S001".into()),
                notes: "Primary harvest combine".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(combine.cost_basis, dec("300000.00"));

        // 2. Raised Breeding Cows: $0.00 tax basis, non-depreciable, held > 24 months
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "COWS-RAISED-2023".into(),
                name: "Raised Angus Breeding Cows (12 head)".into(),
                category: "livestock".into(),
                in_service_date: d(2023, 4, 1),
                cost_basis: Decimal::ZERO,
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::RaisedBreeding,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: Some("cattle".into()),
                serial_or_vin: None,
                notes: "Home-raised cow-calf replacements".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. Purchased Breeding Bull: $10,000, 5-yr MACRS
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "BULL-PURCH-2024".into(),
                name: "Registered Angus Herd Bull".into(),
                category: "livestock".into(),
                in_service_date: d(2024, 2, 1),
                cost_basis: dec("10000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("cattle".into()),
                serial_or_vin: None,
                notes: "Purchased breeding bull".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Post TY2024 depreciation: Combine 14.29% ($42,870) + Bull 20.00% ($2,000) + Raised Cows ($0) = $44,870
        let run24 = post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: "TY2024".into(),
                tax_year: 2024,
                posting_date: d(2024, 12, 31),
                asset_ids: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(run24.total_depreciation, dec("44870.00"));
        assert_eq!(run24.lines.len(), 2); // RaisedBreeding skipped ($0)

        // Post TY2025 depreciation: Combine 24.49% ($73,470) + Bull 32.00% ($3,200) = $76,670
        let run25 = post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: "TY2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(run25.total_depreciation, dec("76670.00"));

        // Trade in Combine in 2026 for $220,000!
        // Adjusted basis = 300,000 - (42,870 + 73,470) = 183,660. Gain = 220,000 - 183,660 = 36,340 (all Sec 1245 recapture!)
        let combine_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-COMBINE-2026".into(),
                asset_id: "COMBINE-S780".into(),
                disposal_date: d(2026, 8, 15),
                sale_proceeds: dec("220000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1500".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                notes: "Trade-in allowance toward S790".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(combine_disp.adjusted_basis, dec("183660.00"));
        assert_eq!(combine_disp.total_gain_loss, dec("36340.00"));
        assert_eq!(combine_disp.section_1245_recapture, dec("36340.00"));
        assert_eq!(combine_disp.section_1231_gain_loss, Decimal::ZERO);

        // Sell Raised Breeding Cows in 2026 (> 24 months held) for $18,000 -> 100% Form 4797 Part I Sec 1231 Capital Gain!
        let raised_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-COWS-2026".into(),
                asset_id: "COWS-RAISED-2023".into(),
                disposal_date: d(2026, 6, 1),
                sale_proceeds: dec("18000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: "Cull raised breeding cows".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(raised_disp.adjusted_basis, Decimal::ZERO);
        assert_eq!(raised_disp.section_1245_recapture, Decimal::ZERO);
        assert_eq!(raised_disp.section_1231_gain_loss, dec("18000.00"));
        assert!(raised_disp.is_long_term_1231);

        // Sell Purchased Bull in 2026 (> 24 months held) for $11,500 (above original $10,000 cost!)
        // Accum depr = $5,200 -> Adj basis = $4,800 -> Total gain = $6,700 -> $5,200 Sec 1245 recapture + $1,500 Sec 1231 cap gain!
        let bull_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-BULL-2026".into(),
                asset_id: "BULL-PURCH-2024".into(),
                disposal_date: d(2026, 5, 1),
                sale_proceeds: dec("11500.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: "Sold herd bull".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(bull_disp.total_gain_loss, dec("6700.00"));
        assert_eq!(bull_disp.section_1245_recapture, dec("5200.00"));
        assert_eq!(bull_disp.section_1231_gain_loss, dec("1500.00"));

        let sched26 = fixed_asset_schedule(&ws, 2026).unwrap();
        assert_eq!(sched26.form_4797_disposals.len(), 3);
        assert_eq!(sched26.total_section_1245_recapture, dec("41540.00"));
        assert_eq!(sched26.total_section_1231_gain_loss, dec("19500.00"));

        // Verify Trial Balance is balanced to the penny!
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
    }

    #[test]
    fn operating_loc_draw_and_term_loan_amortization_and_split_payment() {
        let (_tmp, ws) = new_vault();

        // 1. Register Operating LOC ($250k limit, $0 initial draw) -> 2310
        let loc = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOC-2026".into(),
                loan_kind: LoanKind::OperatingLoc,
                lender_name: "First Bank of Nebraska".into(),
                liability_account: None,
                original_principal: Decimal::ZERO,
                credit_limit: Some(dec("250000.00")),
                apr_percent: dec("8.00"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2027, 1, 15),
                payment_frequency: PaymentFrequency::Monthly,
                term_periods: None,
                proceeds_account: None,
                enterprise_tag: Some("grain".into()),
                notes: "Spring planting operating line".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(loc.liability_account, AccountCode::from("2310"));

        // Draw $60,000 onto 1100 Checking (tagged as financing!)
        let draw = record_loan_draw(
            &ws,
            RecordLoanDrawRequest {
                draw_id: "DRAW-01".into(),
                loan_id: "LOC-2026".into(),
                date: d(2026, 3, 1),
                amount: dec("60000.00"),
                deposit_account: "1100".into(),
                memo: "Seed & fertilizer draw".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(draw.resulting_principal_balance, dec("60000.00"));

        // Verify draw JE carries financing DimensionTags
        let draw_je = find_existing_journal(&ws, &draw.journal_entry_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            draw_je.entry.lines[0]
                .dimensions
                .as_ref()
                .and_then(|d| d.class.as_deref()),
            Some("financing")
        );

        // 2. Register Term Loan ($120,000, 6.00% APR, 5 years = 60 monthly payments) -> 2500
        let term = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "TERM-CNC-01".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Equipment Finance Corp".into(),
                liability_account: None,
                original_principal: dec("120000.00"),
                credit_limit: None,
                apr_percent: dec("6.00"),
                origination_date: d(2026, 1, 1),
                maturity_date: d(2031, 1, 1),
                payment_frequency: PaymentFrequency::Monthly,
                term_periods: Some(60),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                notes: "CNC 5-axis mill loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let sched = amortization_schedule(&term).unwrap();
        assert_eq!(sched.len(), 60);
        assert_eq!(sched[0].interest_amount, dec("600.00")); // 120,000 * 6% / 12
        assert_eq!(sched[59].ending_balance, Decimal::ZERO);
        let sum_princ: Decimal = sched.iter().map(|r| r.principal_amount).sum();
        assert_eq!(sum_princ, dec("120000.00"));

        // Auto-split first payment ($2,319.94 -> $600.00 interest + $1,719.94 principal)
        let pmt = record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: "PMT-01".into(),
                loan_id: "TERM-CNC-01".into(),
                date: d(2026, 2, 1),
                total_payment: Some(sched[0].scheduled_payment),
                principal_amount: None,
                interest_amount: None,
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: "Payment #1".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(pmt.interest_amount, dec("600.00"));
        assert_eq!(pmt.principal_amount, sched[0].principal_amount);
        assert_eq!(pmt.remaining_principal_balance, sched[0].ending_balance);

        // Verify Trial Balance & 6550 Interest Expense!
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(
            tb.account_debit_minus_credit(accounts::INTEREST_EXPENSE),
            dec("600.00")
        );
    }

    #[test]
    fn form_1099_nec_and_misc_rent_exclude_cards_and_corporations() {
        let (_tmp, ws) = new_vault();

        // 1. Landlord Merle Novak ($38,000 cash rent -> 1099-MISC Box 1!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-NOVAK".into(),
                legal_name: "Merle Novak".into(),
                tin_or_ein: "XXX-XX-4411".into(),
                entity_type: VendorEntityType::Individual,
                track_1099: true,
                form_1099_type: Form1099Type::MiscRent,
                is_attorney_or_medical: false,
                address: Some("RR 2, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Custom Harvester LLC ($8,500 ACH + $1,200 Credit Card -> $8,500 on 1099-NEC, $1,200 excluded!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-HARVEST".into(),
                legal_name: "Platte Valley Custom Harvesting LLC".into(),
                tin_or_ein: "47-2233445".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. C-Corp Supplier ($12,000 check -> EXCLUDED corporate entity!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-AGCORP".into(),
                legal_name: "Midwest Ag Supply Inc.".into(),
                tin_or_ein: "47-9988771".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Attorney S-Corp ($2,500 check -> INCLUDED despite S-Corp per IRC § 6045(f)!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-LAW".into(),
                legal_name: "Keller Ag Law PC".into(),
                tin_or_ein: "47-6655443".into(),
                entity_type: VendorEntityType::SCorp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: true,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 5. Freelancer paid $450 check (below $600) + $900 PayPal (excluded 1099-K) -> NOT reportable!
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-FREELANCE".into(),
                legal_name: "Sam Rivera".into(),
                tin_or_ein: "XXX-XX-9012".into(),
                entity_type: VendorEntityType::SoleProp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay Merle Novak $38,000 via AP bill + Bank Checking
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "RENT-2026".into(),
                date: d(2026, 3, 1),
                due_date: Some(d(2026, 3, 15)),
                vendor_id: "V-NOVAK".into(),
                vendor_name: "Merle Novak".into(),
                printed_reference: "LEASE-2026".into(),
                receipt_id: None,
                offset_account: Some("6300".into()),
                description: "Cash rent 160 acres Saunders County".into(),
                amount: dec("38000.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-NOVAK-1".into(),
                bill_id: "RENT-2026".into(),
                vendor_id: Some("V-NOVAK".into()),
                date: d(2026, 3, 10),
                amount: dec("38000.00"),
                pay_from_account: "1100".into(),
                reference: "CHECK #1045".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay Custom Harvester: $8,500 ACH + $1,200 Business Credit Card (2050)
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "HARV-2026".into(),
                date: d(2026, 10, 20),
                due_date: Some(d(2026, 11, 20)),
                vendor_id: "V-HARVEST".into(),
                vendor_name: "Platte Valley Custom Harvesting LLC".into(),
                printed_reference: "INV-882".into(),
                receipt_id: None,
                offset_account: Some("6360".into()),
                description: "Custom combining".into(),
                amount: dec("9700.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-HARV-ACH".into(),
                bill_id: "HARV-2026".into(),
                vendor_id: Some("V-HARVEST".into()),
                date: d(2026, 10, 25),
                amount: dec("8500.00"),
                pay_from_account: "1100".into(),
                reference: "ACH-882".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-HARV-CC".into(),
                bill_id: "HARV-2026".into(),
                vendor_id: Some("V-HARVEST".into()),
                date: d(2026, 10, 26),
                amount: dec("1200.00"),
                pay_from_account: "2050".into(),
                reference: "VISA-882".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay C-Corp $12,000 check, Attorney S-Corp $2,500 check, Freelancer $450 check + $900 PayPal
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-CORP".into(),
                vendor_id: "V-AGCORP".into(),
                date: d(2026, 5, 1),
                amount: dec("12000.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6320".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Parts & supplies".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-LAW".into(),
                vendor_id: "V-LAW".into(),
                date: d(2026, 6, 10),
                amount: dec("2500.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Land lease legal review".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-FREE-CHK".into(),
                vendor_id: "V-FREELANCE".into(),
                date: d(2026, 7, 1),
                amount: dec("450.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Drone field photography".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-FREE-PP".into(),
                vendor_id: "V-FREELANCE".into(),
                date: d(2026, 7, 15),
                amount: dec("900.00"),
                payment_channel: PaymentChannel::ThirdPartyNetwork,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "PayPal invoice #99".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();

        // 1099-MISC Box 1 Rent: Merle Novak $38,000!
        assert_eq!(summary.misc_rent_vendors.len(), 1);
        assert_eq!(summary.misc_rent_vendors[0].vendor_id, "V-NOVAK");
        assert_eq!(summary.misc_rent_vendors[0].reportable_amount, dec("38000.00"));
        assert_eq!(summary.total_1099_misc_rent, dec("38000.00"));

        // 1099-NEC Box 1: Platte Valley ($8,500, $1,200 CC excluded!) + Keller Law S-Corp ($2,500) = $11,000!
        assert_eq!(summary.nec_vendors.len(), 2);
        assert_eq!(summary.total_1099_nec, dec("11000.00"));
        let harv = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-HARVEST")
            .unwrap();
        assert_eq!(harv.reportable_amount, dec("8500.00"));
        assert_eq!(harv.excluded_card_or_pse_amount, dec("1200.00"));

        // Excluded Corporate: Midwest Ag Supply Inc. ($12,000)
        assert_eq!(summary.excluded_corporate_vendors.len(), 1);
        assert_eq!(summary.excluded_corporate_vendors[0].vendor_id, "V-AGCORP");

        // Below Threshold: Sam Rivera ($450 check, $900 PayPal excluded under 1099-K)
        assert_eq!(summary.below_threshold_vendors.len(), 1);
        assert_eq!(summary.below_threshold_vendors[0].vendor_id, "V-FREELANCE");
        assert_eq!(summary.below_threshold_vendors[0].reportable_amount, dec("450.00"));
        assert_eq!(summary.below_threshold_vendors[0].excluded_card_or_pse_amount, dec("900.00"));

        // Total excluded 1099-K card/PSE = $1,200 + $900 = $2,100
        assert_eq!(summary.excluded_card_1099k_total, dec("2100.00"));
    }
}

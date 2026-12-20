use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_compliance::us_tax::{
    TaxableCategory, UsTaxRateEntry, normalize_us_state,
};
use bomcad_compliance::{
    ExemptionCertificate, NexusConfig, StateNexus, UsRateTable, UsSalesTaxPack,
};
use bomcad_erp_core::{
    AccountCode, AccountType, CompliancePack, CostCenter, Currency, DimensionTags, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventStore, FiscalPeriod, InvoiceKind, JournalEntry,
    JournalLine, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit, accounts,
};
use bomcad_master::BusinessProfile;

use crate::accounts::{
    AccountRole, BooksAccount, CreateAccountRequest, build_finance_engine, create_account,
    load_accounts_catalog, require_active_account, resolve_account_by_role, small_biz_accounts,
};
use crate::purchasing::company_party_info;
use crate::reports::{FARM_TAX_LINE, extract_schedule_f_line_key};
use crate::types::{ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy};
use crate::workspace::BooksWorkspace;

fn decimal_to_minor_u128(amount: Decimal, scale: u32, label: &str) -> ErpResult<u128> {
    if amount < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "{label} cannot be negative ({amount})"
        )));
    }
    let normalized = amount.normalize();
    if normalized.scale() > scale {
        return Err(ErpError::Validation(format!(
            "{label} precision ({}) exceeds currency scale ({scale})",
            normalized.scale()
        )));
    }
    let factor = 10u128
        .checked_pow(scale - normalized.scale())
        .ok_or_else(|| ErpError::Validation(format!("{label} scale overflow")))?;
    normalized
        .mantissa()
        .unsigned_abs()
        .checked_mul(factor)
        .ok_or_else(|| ErpError::Validation(format!("{label} minor-unit overflow")))
}

fn minor_u128_to_decimal(units: u128, scale: u32, label: &str) -> ErpResult<Decimal> {
    let signed = i128::try_from(units)
        .map_err(|_| ErpError::Validation(format!("{label} exceeds decimal range")))?;
    Decimal::try_from_i128_with_scale(signed, scale)
        .map_err(|err| ErpError::Validation(format!("{label} decimal conversion failed: {err}")))
}

fn rate_decimal_to_ppm(rate: Decimal) -> ErpResult<u32> {
    if rate < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "tax rate cannot be negative ({rate})"
        )));
    }
    let scaled = (rate * Decimal::from(1_000_000u32)).round();
    u32::try_from(scaled.mantissa())
        .map_err(|_| ErpError::Validation(format!("tax rate out of bounds ({rate})")))
}

/// IRS Form 4136 credit rate per gallon for undyed diesel used off-road ($0.244 excise - $0.001 LUST).
pub const FORM_4136_UNDYED_DIESEL_RATE: &str = "0.243";
/// IRS Form 4136 credit rate per gallon for gasoline used off-road ($0.184 excise - $0.001 LUST).
pub const FORM_4136_GASOLINE_RATE: &str = "0.183";

// ============================================================================
// 1. Persisted Company TaxProfile & Bounded US Sales Tax
// ============================================================================

/// Persisted company US sales tax configuration stored in the books' event log.
///
/// Eliminates the need to supply transient `nexus_states`, exemption certificates, or custom
/// municipal overrides on every `calculate_bounded_us_tax` call.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaxProfile {
    /// Two-letter US state codes where the company has registered sales tax nexus.
    #[serde(default)]
    pub nexus_states: Vec<String>,
    /// Detailed per-state nexus registrations (physical/economic, registration ID, effective dates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state_registrations: Vec<StateNexus>,
    /// Saved buyer/company exemption certificates (resale, NE Form 13 manufacturing/agricultural, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exemption_certificates: Vec<ExemptionCertificate>,
    /// Custom structured destination rate overrides layered over the built-in 50-state+DC table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_rate_overrides: Vec<UsTaxRateEntry>,
    /// Optional custom CSV rate table rows layered over the built-in 50-state+DC table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rate_table_csv: Option<String>,
    /// Optional default item/service taxability category for this company.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_item_category: Option<TaxableCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
}

/// Request to persist or replace the company's [`TaxProfile`] in the books' event store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertTaxProfileRequest {
    #[serde(default)]
    pub nexus_states: Vec<String>,
    #[serde(default)]
    pub state_registrations: Vec<StateNexus>,
    #[serde(default)]
    pub exemption_certificates: Vec<ExemptionCertificate>,
    #[serde(default)]
    pub custom_rate_overrides: Vec<UsTaxRateEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rate_table_csv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_item_category: Option<TaxableCategory>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Persists the company's [`TaxProfile`] (nexus states, exemption certs, custom overrides) in
/// the books' event store so subsequent tax calculations use durable company settings.
pub fn upsert_tax_profile(
    ws: &BooksWorkspace,
    req: UpsertTaxProfileRequest,
) -> ErpResult<TaxProfile> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.tax.profile.upsert")?;

    let mut nexus_set: BTreeSet<String> = BTreeSet::new();
    for st in &req.nexus_states {
        let trimmed = st.trim();
        if !trimmed.is_empty() {
            nexus_set.insert(normalize_us_state(trimmed)?);
        }
    }

    let mut regs = Vec::with_capacity(req.state_registrations.len());
    for mut reg in req.state_registrations {
        let code = normalize_us_state(&reg.state)?;
        if reg.registration_id.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "nexus registration_id for state {code} cannot be empty"
            )));
        }
        reg.state = code.clone();
        nexus_set.insert(code);
        regs.push(reg);
    }

    let mut certs = Vec::with_capacity(req.exemption_certificates.len());
    for mut cert in req.exemption_certificates {
        if cert.certificate_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "exemption certificate_id cannot be empty".into(),
            ));
        }
        if cert.valid_until < cert.valid_from {
            return Err(ErpError::Validation(format!(
                "exemption certificate '{}' valid_until precedes valid_from",
                cert.certificate_id
            )));
        }
        for s in &mut cert.states {
            *s = normalize_us_state(s)?;
        }
        certs.push(cert);
    }

    let mut overrides = Vec::with_capacity(req.custom_rate_overrides.len());
    let mut validator_table = UsRateTable::new();
    for mut entry in req.custom_rate_overrides {
        entry.state = normalize_us_state(&entry.state)?;
        validator_table.add_entry(entry.clone())?;
        overrides.push(entry);
    }

    let cleaned_csv = req
        .custom_rate_table_csv
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref csv_data) = cleaned_csv {
        UsRateTable::from_csv_str(csv_data)?;
    }

    let now = Utc::now();
    let profile = TaxProfile {
        nexus_states: nexus_set.into_iter().collect(),
        state_registrations: regs,
        exemption_certificates: certs,
        custom_rate_overrides: overrides,
        custom_rate_table_csv: cleaned_csv,
        default_item_category: req.default_item_category,
        updated_at: Some(now),
        updated_by: Some(actor.id.clone()),
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_tax_profile",
        "default",
        "books.tax_profile_upserted",
        serde_json::to_value(&profile)?,
    );
    ws.store().append(&[ev])?;
    Ok(profile)
}

/// Loads the company's latest persisted [`TaxProfile`] from the books' event store (or returns an
/// empty default profile if none has been configured yet).
pub fn get_tax_profile(ws: &BooksWorkspace) -> ErpResult<TaxProfile> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_tax_profile".to_string()),
        aggregate_id: Some("default".to_string()),
        event_type: Some("books.tax_profile_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    match events.pop() {
        Some(ev) => Ok(serde_json::from_value(ev.payload)?),
        None => Ok(TaxProfile::default()),
    }
}

/// Request to calculate bounded US destination sales tax (use [`BoundedUsTaxV2Request`] to specify `item_category`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoundedUsTaxRequest {
    pub date: NaiveDate,
    pub ship_to_state: String,
    pub ship_to_city: String,
    pub ship_to_postal_code: String,
    #[serde(default = "default_us")]
    pub ship_to_country: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub subtotal: Decimal,
    #[serde(default)]
    pub is_credit_note: bool,
    /// Optional additional states where the company has nexus; merged with persisted [`TaxProfile`].
    #[serde(default)]
    pub nexus_states: Vec<String>,
    /// Optional registered buyer exemption certificate ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_tax_id: Option<String>,
    /// Optional custom CSV rate table overriding the built-in rate table for this quote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rate_table_csv: Option<String>,
}

/// Extended v2 request to calculate bounded US destination sales tax with product/service
/// [`TaxableCategory`] rules (`tangible_goods`, `lawn_care_maintenance`, `landscaping_install`,
/// `cnc_machining_manufacturing`, `agricultural_input`, `professional_service`, `shipping`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoundedUsTaxV2Request {
    pub date: NaiveDate,
    pub ship_to_state: String,
    pub ship_to_city: String,
    pub ship_to_postal_code: String,
    #[serde(default = "default_us")]
    pub ship_to_country: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub subtotal: Decimal,
    #[serde(default)]
    pub is_credit_note: bool,
    /// Optional additional states where the company has nexus; merged with persisted [`TaxProfile`].
    #[serde(default)]
    pub nexus_states: Vec<String>,
    /// Optional registered buyer exemption certificate ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_tax_id: Option<String>,
    /// Optional custom CSV rate table overriding the built-in rate table for this quote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rate_table_csv: Option<String>,
    /// Product or service taxability category (`tangible_goods`, `lawn_care_maintenance`,
    /// `landscaping_install`, `cnc_machining_manufacturing`, `agricultural_input`,
    /// `professional_service`, `shipping`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_category: Option<TaxableCategory>,
}

impl From<BoundedUsTaxRequest> for BoundedUsTaxV2Request {
    fn from(r: BoundedUsTaxRequest) -> Self {
        Self {
            date: r.date,
            ship_to_state: r.ship_to_state,
            ship_to_city: r.ship_to_city,
            ship_to_postal_code: r.ship_to_postal_code,
            ship_to_country: r.ship_to_country,
            subtotal: r.subtotal,
            is_credit_note: r.is_credit_note,
            nexus_states: r.nexus_states,
            exemption_certificate_id: r.exemption_certificate_id,
            buyer_tax_id: r.buyer_tax_id,
            custom_rate_table_csv: r.custom_rate_table_csv,
            item_category: None,
        }
    }
}

fn default_us() -> String {
    "US".to_string()
}

/// Honest bounded US sales tax quote explicitly distinguishing verified local rates,
/// state-only baselines, statutory service/product exemptions, and external filing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedTaxQuote {
    pub supported: bool,
    #[serde(default)]
    pub local_rate_verified: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub state_baseline_rate: Option<Decimal>,
    #[serde(default)]
    pub item_category: TaxableCategory,
    pub jurisdiction: String,
    pub rate_source: String,
    pub filing_status: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt_or_unsupported_reason: Option<String>,
    pub breakdown: Vec<bomcad_erp_core::TaxBreakdownLine>,
}

/// Calculates US destination sales tax via `bomcad-compliance::UsSalesTaxPack` using the company's
/// persisted [`TaxProfile`] (nexus states, exemption certs, custom overrides) merged with any
/// request-level overrides, enforcing state service/product [`TaxableCategory`] rules and
/// reporting local districts whose rates could not be verified.
pub fn calculate_bounded_us_tax(
    ws: &BooksWorkspace,
    req: impl Into<BoundedUsTaxV2Request>,
) -> ErpResult<BoundedTaxQuote> {
    let req: BoundedUsTaxV2Request = req.into();
    let profile = get_tax_profile(ws)?;
    let effective_category = req
        .item_category
        .or(profile.default_item_category)
        .unwrap_or(TaxableCategory::TangibleGoods);

    let mut nexus = NexusConfig::new();
    let mut registered_codes: BTreeSet<String> = BTreeSet::new();
    for reg in &profile.state_registrations {
        let code = normalize_us_state(&reg.state)?;
        nexus.add_nexus(reg.clone())?;
        registered_codes.insert(code);
    }
    for st in profile.nexus_states.iter().chain(req.nexus_states.iter()) {
        let trimmed = st.trim();
        if trimmed.is_empty() {
            continue;
        }
        let code = normalize_us_state(trimmed)?;
        if registered_codes.insert(code.clone()) {
            nexus.add_nexus(StateNexus {
                state: code.clone(),
                nexus_type: bomcad_compliance::NexusType::Physical,
                registration_id: format!("REG-{code}"),
                effective_from: NaiveDate::from_ymd_opt(2020, 1, 1)
                    .ok_or_else(|| ErpError::Validation("invalid nexus effective_from date".into()))?,
                effective_until: None,
            })?;
        }
    }

    let (rates, rate_source) = match req
        .custom_rate_table_csv
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(csv_data) => (
            UsRateTable::from_csv_str(csv_data)?,
            "custom_csv_rate_table (local, non-filing)".to_string(),
        ),
        None => {
            let mut tbl = UsRateTable::with_default_hubs();
            let mut has_profile_overrides = false;
            if let Some(ref csv_data) = profile.custom_rate_table_csv {
                let extra = UsRateTable::from_csv_str(csv_data)?;
                for entry in extra.entries() {
                    tbl.add_entry(entry.clone())?;
                }
                has_profile_overrides = true;
            }
            for entry in &profile.custom_rate_overrides {
                tbl.add_entry(entry.clone())?;
                has_profile_overrides = true;
            }
            let src = if has_profile_overrides {
                "UsSalesTaxPack 50-state+DC + company TaxProfile overrides (local calculation only)"
                    .to_string()
            } else {
                "UsSalesTaxPack 50-state+DC baseline + verified metro table (local calculation only)"
                    .to_string()
            };
            (tbl, src)
        }
    };

    let detailed_lookup = rates.lookup_detailed(
        &req.ship_to_state,
        &req.ship_to_city,
        &req.ship_to_postal_code,
    );

    let mut pack = UsSalesTaxPack::new(nexus, rates);
    for cert in &profile.exemption_certificates {
        pack.register_exemption(cert.clone())?;
    }

    // Resolve certificate: explicit request cert -> saved cert, else auto-register ad-hoc cert ID,
    // else match a saved certificate on file for `(buyer_tax_id, ship_to_state, date)`.
    let mut effective_cert_id = req
        .exemption_certificate_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if let Some(ref cert_id) = effective_cert_id {
        if pack.get_exemption(cert_id).is_none() {
            return Err(ErpError::Validation(format!(
                "exemption certificate '{cert_id}' is not registered in the company tax profile; register it before claiming a tax exemption"
            )));
        }
    } else if let Some(buyer_tid) = req
        .buyer_tax_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(matched) = profile.exemption_certificates.iter().find(|c| {
            !c.buyer_tax_id.trim().is_empty()
                && c.is_valid_for(buyer_tid, &req.ship_to_state, req.date)
        }) {
            effective_cert_id = Some(matched.certificate_id.clone());
        }
    }

    let sub = round_ccy(req.subtotal.abs(), Currency::USD);
    let mut inv = TaxInvoice {
        invoice_id: "TAX-QUOTE".to_string(),
        company: ws.company().clone(),
        series: "QT".to_string(),
        folio: "1".to_string(),
        kind: if req.is_credit_note {
            InvoiceKind::CreditNote
        } else {
            InvoiceKind::Standard
        },
        issue_datetime: date_to_utc(req.date),
        due_date: req.date,
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: company_party_info(ws),
        buyer: PartyTaxInfo {
            legal_name: "Quote Buyer".to_string(),
            tax_id: req.buyer_tax_id.clone().unwrap_or_default(),
            country_iso2: req.ship_to_country.clone(),
            postal_code: req.ship_to_postal_code.clone(),
            state: req.ship_to_state.clone(),
            city: req.ship_to_city.clone(),
            street: String::new(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: effective_cert_id,
        },
        payment_terms: "Net 30".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "transfer".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new(if effective_category == TaxableCategory::Shipping {
                "SHIPPING"
            } else {
                "ITEM"
            }),
            description: format!("Item ({})", effective_category.as_invoice_tax_category()),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: sub,
            line_total: sub,
            commodity_code: None,
            tax_category: effective_category.as_invoice_tax_category().to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: sub,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: sub,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    match pack.calculate_tax(&mut inv) {
        Ok(res) => {
            let scale = ws.currency().minor_units();
            let basis_u = decimal_to_minor_u128(round_ccy(inv.subtotal, ws.currency()), scale, "taxable subtotal")?;
            let tax_u = decimal_to_minor_u128(round_ccy(inv.tax_total, ws.currency()), scale, "tax total")?;
            let combined_rate: Decimal = res.breakdown.iter().map(|b| b.rate).sum();
            let rate_ppm = rate_decimal_to_ppm(combined_rate)?;
            let verified_quote = bomcad_erp_kernel::tax_payroll::verify_tax_quote(
                basis_u,
                tax_u,
                rate_ppm,
                1_000_000,
                res.exempt_reason.is_some(),
            )
            .map_err(|err| ErpError::Validation(format!("sales tax verification failed: {err:?}")))?;
            let verified_sub = minor_u128_to_decimal(verified_quote.taxable_basis(), scale, "taxable subtotal")?;
            let verified_tax = minor_u128_to_decimal(verified_quote.tax_amount(), scale, "tax total")?;
            let verified_grand = minor_u128_to_decimal(verified_quote.gross_total(), scale, "tax grand total")?;
            let _ = (verified_quote.rate_ppm(), verified_quote.is_exempt());

            let sign = if req.is_credit_note {
                Decimal::from(-1)
            } else {
                Decimal::ONE
            };
            Ok(BoundedTaxQuote {
                supported: true,
                local_rate_verified: detailed_lookup.local_rate_verified
                    || res.exempt_reason.is_some(),
                state_baseline_rate: detailed_lookup.state_baseline_rate,
                item_category: effective_category,
                jurisdiction: res.jurisdiction,
                rate_source,
                filing_status:
                    "not_filed (local calculation only; external state filing tracked separately)"
                        .to_string(),
                subtotal: verified_sub * sign,
                tax_total: verified_tax * sign,
                grand_total: verified_grand * sign,
                exempt_or_unsupported_reason: res.exempt_reason,
                breakdown: res.breakdown,
            })
        }
        Err(ErpError::NotFound(reason)) => Ok(BoundedTaxQuote {
            supported: false,
            local_rate_verified: false,
            state_baseline_rate: detailed_lookup.state_baseline_rate,
            item_category: effective_category,
            jurisdiction: format!(
                "{}-{}-{}",
                req.ship_to_country, req.ship_to_state, req.ship_to_city
            ),
            rate_source,
            filing_status: "unsupported_jurisdiction".to_string(),
            subtotal: sub,
            tax_total: Decimal::ZERO,
            grand_total: sub,
            exempt_or_unsupported_reason: Some(format!(
                "Unsupported jurisdiction in local rate table: {reason}. Import a verified rate CSV, add a TaxProfile custom override, or configure an external tax provider."
            )),
            breakdown: vec![],
        }),
        Err(e) => Err(e),
    }
}

// ============================================================================
// 2. External Payroll Import (Form 941 & Form 943 / H-2A Agricultural Payroll)
// ============================================================================

/// Payroll register import request (use [`PayrollRegisterImportV2Request`] to specify Form 943 / H-2A agricultural flags).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PayrollRegisterImportRequest {
    pub batch_id: String,
    #[serde(default = "default_provider")]
    pub provider_name: String,
    pub pay_period_start: NaiveDate,
    pub pay_period_end: NaiveDate,
    pub posting_date: NaiveDate,
    #[serde(default = "default_checking_acct")]
    pub bank_account: String,
    pub lines: Vec<PayrollLineInput>,
    /// Optional separate tax remittance withdrawal date (credits bank, clears `2220` + `2230`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_remittance_date: Option<NaiveDate>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 payroll register import request supporting Form 943 agricultural payroll and
/// IRC § 3121(b)(1) FICA-exempt H-2A wage separation while routing employer taxes to `2230`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PayrollRegisterImportV2Request {
    pub batch_id: String,
    #[serde(default = "default_provider")]
    pub provider_name: String,
    pub pay_period_start: NaiveDate,
    pub pay_period_end: NaiveDate,
    pub posting_date: NaiveDate,
    #[serde(default = "default_checking_acct")]
    pub bank_account: String,
    pub lines: Vec<PayrollLineV2Input>,
    /// Optional separate tax remittance withdrawal date (credits bank, clears `2220` + `2230`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_remittance_date: Option<NaiveDate>,
    /// Filing form: `"941"` (default quarterly) or `"943"` (annual agricultural payroll).
    #[serde(default = "default_payroll_form")]
    pub payroll_form: String,
    /// Explicit Form 943 agricultural payroll flag (auto-enabled if any line carries H-2A wages).
    #[serde(default)]
    pub is_agricultural_form_943: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_provider() -> String {
    "External Payroll Provider (Gusto/ADP import)".to_string()
}

fn default_checking_acct() -> String {
    small_biz_accounts::CHECKING.to_string()
}

fn default_payroll_form() -> String {
    "941".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PayrollLineInput {
    pub cost_center: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub gross_wages: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub employer_taxes: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub employee_withholdings: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub net_pay: Decimal,
}

/// Extended v2 payroll line supporting H-2A FICA-exempt agricultural wages and enterprise tags.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PayrollLineV2Input {
    pub cost_center: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub gross_wages: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub employer_taxes: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub employee_withholdings: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub net_pay: Decimal,
    /// True when this line pays H-2A agricultural workers (FICA/FUTA-exempt per IRC § 3121(b)(1)).
    #[serde(default)]
    pub is_h2a_exempt: bool,
    /// Optional partial FICA-exempt H-2A wage slice within `gross_wages`.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub h2a_exempt_wages: Option<Decimal>,
    /// Optional enterprise/farm/job analytical tag attached to the payroll expense lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
}

impl From<PayrollLineInput> for PayrollLineV2Input {
    fn from(l: PayrollLineInput) -> Self {
        Self {
            cost_center: l.cost_center,
            gross_wages: l.gross_wages,
            employer_taxes: l.employer_taxes,
            employee_withholdings: l.employee_withholdings,
            net_pay: l.net_pay,
            is_h2a_exempt: false,
            h2a_exempt_wages: None,
            enterprise_tag: None,
        }
    }
}

impl From<PayrollRegisterImportRequest> for PayrollRegisterImportV2Request {
    fn from(r: PayrollRegisterImportRequest) -> Self {
        Self {
            batch_id: r.batch_id,
            provider_name: r.provider_name,
            pay_period_start: r.pay_period_start,
            pay_period_end: r.pay_period_end,
            posting_date: r.posting_date,
            bank_account: r.bank_account,
            lines: r.lines.into_iter().map(Into::into).collect(),
            tax_remittance_date: r.tax_remittance_date,
            payroll_form: default_payroll_form(),
            is_agricultural_form_943: false,
            sign_off: r.sign_off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollImportSummary {
    pub batch_id: String,
    pub provider_name: String,
    pub idempotent_replay: bool,
    pub payroll_journal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_remittance_journal_id: Option<String>,
    #[serde(default = "default_payroll_form")]
    pub payroll_form: String,
    #[serde(default)]
    pub is_agricultural_form_943: bool,
    #[serde(default = "default_employer_tax_acct")]
    pub employer_tax_liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_wages: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_fica_subject_wages: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_h2a_exempt_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_pay: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_remittance: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub provider_boundary_note: String,
    #[serde(default)]
    pub is_reversed: bool,
}

fn default_employer_tax_acct() -> AccountCode {
    AccountCode::from(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReversePayrollRequest {
    pub batch_id: String,
    pub reversal_date: NaiveDate,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Annual summary of imported payroll batches separating Form 941 vs Form 943 and FICA-exempt H-2A wages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollAnnualFilingSummary {
    pub tax_year: i32,
    pub batch_count: usize,
    pub form_941_batch_count: usize,
    pub form_943_batch_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_fica_subject_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_h2a_exempt_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_pay: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub form_941_gross_wages: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub form_941_fica_subject_wages: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub form_943_gross_wages: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub form_943_fica_subject_wages: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PayrollImportedEventMirror {
    batch_id: String,
    journal_entry_id: String,
    pay_period_start: NaiveDate,
    pay_period_end: NaiveDate,
    posting_date: NaiveDate,
    currency: Currency,
    payroll_form: String,
    is_agricultural_form_943: bool,
    employer_tax_liability_account: String,
    #[serde(with = "rust_decimal::serde::str")]
    total_gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_fica_subject_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_h2a_exempt_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_net_pay: Decimal,
    cost_center_count: usize,
}

/// Imports an external payroll register into the Universal Journal with strict idempotency
/// by `batch_id`.
///
/// Key statutory accounting invariants:
/// - Employer payroll taxes credit `2230` (`accounts::EMPLOYER_PAYROLL_TAX_PAYABLE`) and do not
///   touch `2200` (`accounts::TAX_PAYABLE` / Sales Tax Payable).
/// - Employee withholdings credit `2220` (`accounts::WITHHOLDING_TAX_PAYABLE`).
/// - Form 943 agricultural payroll and IRC § 3121(b)(1) FICA-exempt H-2A wages are tracked and
///   dimension-tagged separately from FICA-subject wages.
/// - Optional tax remittance clears `2220` + `2230` against the paying bank account.
pub fn import_payroll_register(
    ws: &BooksWorkspace,
    req: impl Into<PayrollRegisterImportV2Request>,
) -> ErpResult<PayrollImportSummary> {
    let req: PayrollRegisterImportV2Request = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payroll.import")?;
    let batch_id = req.batch_id.trim();
    if batch_id.is_empty() {
        return Err(ErpError::Validation("batch_id must not be empty".into()));
    }
    if req.pay_period_end < req.pay_period_start {
        return Err(ErpError::Validation(format!(
            "payroll batch '{batch_id}': pay_period_end ({}) precedes pay_period_start ({})",
            req.pay_period_end, req.pay_period_start
        )));
    }
    if req.lines.is_empty() {
        return Err(ErpError::Validation(format!(
            "payroll batch '{batch_id}' must contain at least one cost-center line"
        )));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        aggregate_id: Some(batch_id.to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;
    let existing_prior = prior.into_iter().next();

    let pre_catalog = load_accounts_catalog(ws)?;
    let check_payroll_liability = |code: &str, label: &str| -> ErpResult<()> {
        if let Some(acct) = pre_catalog.get(&AccountCode::from(code)) {
            if !is_payroll_liability_account(acct) {
                return Err(ErpError::Validation(format!(
                    "Account {code} ('{}') is not a {label} liability account; remap or assign a dedicated payroll tax liability account before posting payroll",
                    acct.name
                )));
            }
        }
        Ok(())
    };
    check_payroll_liability(accounts::WITHHOLDING_TAX_PAYABLE, "payroll withholding")?;
    check_payroll_liability(
        accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
        "employer payroll tax",
    )?;

    // Ensure `2230` Employer Payroll Tax Payable exists in the company's COA so employer payroll
    // liabilities never bleed into `2200` Sales Tax Payable.
    ensure_system_books_account(
        ws,
        &req.sign_off,
        accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
        "Employer Payroll Tax Payable",
        AccountType::Liability,
        AccountRole::TaxPayable,
        Some("Form 941 / Form 943 Employer FICA & FUTA"),
    )?;

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, &req.bank_account)?;
    let payroll_exp_acct = resolve_account_by_role(ws, AccountRole::Payroll, accounts::PAYROLL_EXPENSE)?;
    if !catalog.contains_key(&payroll_exp_acct) {
        ensure_system_books_account(
            ws,
            &req.sign_off,
            payroll_exp_acct.as_str(),
            "Payroll Expense",
            AccountType::Expense,
            AccountRole::Payroll,
            Some("Schedule C Line 26 / Schedule F Line 22"),
        )?;
    }
    let is_ag_farm_profile = ws.business_profile() == Some(BusinessProfile::AgFarm);
    let ccy = ws.currency();

    let mut has_any_h2a = false;
    let mut warnings = Vec::new();

    struct NormalizedLine {
        cost_center: CostCenter,
        h2a_wages: Decimal,
        fica_wages: Decimal,
        employer_taxes: Decimal,
        is_h2a_only: bool,
        enterprise_tag: Option<String>,
    }

    let scale = ccy.minor_units();
    let mut verified_lines = Vec::with_capacity(req.lines.len());
    let mut normalized_lines = Vec::with_capacity(req.lines.len());
    for l in &req.lines {
        let cc_str = l.cost_center.trim();
        if cc_str.is_empty() {
            return Err(ErpError::Validation(
                "payroll line cost_center must not be empty".into(),
            ));
        }
        let gross = round_ccy(l.gross_wages, ccy);
        let emp_tax = round_ccy(l.employer_taxes, ccy);
        let emp_wh = round_ccy(l.employee_withholdings, ccy);
        let net = round_ccy(l.net_pay, ccy);

        if gross < Decimal::ZERO
            || emp_tax < Decimal::ZERO
            || emp_wh < Decimal::ZERO
            || net < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "payroll batch '{batch_id}' cost center '{cc_str}' contains negative amounts"
            )));
        }

        let h2a_wages = match l.h2a_exempt_wages {
            Some(explicit) => {
                let rounded = round_ccy(explicit, ccy);
                if rounded < Decimal::ZERO || rounded > gross {
                    return Err(ErpError::Validation(format!(
                        "payroll batch '{batch_id}' cost center '{cc_str}': h2a_exempt_wages ({rounded}) must be within 0..={gross}"
                    )));
                }
                rounded
            }
            None if l.is_h2a_exempt => gross,
            None => Decimal::ZERO,
        };
        if h2a_wages > Decimal::ZERO || l.is_h2a_exempt {
            has_any_h2a = true;
        }

        let gross_u = decimal_to_minor_u128(gross, scale, "gross_wages")?;
        let emp_wh_u = decimal_to_minor_u128(emp_wh, scale, "employee_withholdings")?;
        let net_u = decimal_to_minor_u128(net, scale, "net_pay")?;
        let emp_tax_u = decimal_to_minor_u128(emp_tax, scale, "employer_taxes")?;
        let h2a_u = decimal_to_minor_u128(h2a_wages, scale, "h2a_exempt_wages")?;
        let verified_line = bomcad_erp_kernel::tax_payroll::verify_payroll_line(
            gross_u, emp_wh_u, net_u, emp_tax_u, h2a_u,
        )
        .map_err(|err| match err {
            bomcad_erp_kernel::tax_payroll::PayrollError::UnbalancedLine => ErpError::Validation(format!(
                "unbalanced payroll line for cost center '{cc_str}': gross_wages ({gross}) != withholdings ({emp_wh}) + net_pay ({net})"
            )),
            bomcad_erp_kernel::tax_payroll::PayrollError::H2aExceedsGross => ErpError::Validation(format!(
                "payroll batch '{batch_id}' cost center '{cc_str}': h2a_exempt_wages ({h2a_wages}) must be within 0..={gross}"
            )),
            other => ErpError::Validation(format!(
                "payroll line verification failed for cost center '{cc_str}': {other:?}"
            )),
        })?;
        let fica_wages = minor_u128_to_decimal(verified_line.fica_subject_wages(), scale, "fica_subject_wages")?;
        let verified_h2a = minor_u128_to_decimal(verified_line.h2a_exempt_wages(), scale, "h2a_exempt_wages")?;
        let verified_emp_tax = minor_u128_to_decimal(verified_line.employer_taxes(), scale, "employer_taxes")?;
        let _ = (
            verified_line.gross_wages(),
            verified_line.employee_withholdings(),
            verified_line.net_pay(),
            verified_line.employer_total_cost(),
        );
        verified_lines.push(verified_line);

        let is_h2a_only = verified_h2a == gross && gross > Decimal::ZERO;
        if is_h2a_only && verified_emp_tax > Decimal::ZERO {
            warnings.push(format!(
                "Cost center '{cc_str}' is 100% H-2A agricultural wages (FICA/FUTA exempt per IRC § 3121(b)(1)) yet carries employer_taxes={verified_emp_tax}; verify this is a non-FICA state assessment only."
            ));
        }

        normalized_lines.push(NormalizedLine {
            cost_center: CostCenter::new(cc_str),
            h2a_wages: verified_h2a,
            fica_wages,
            employer_taxes: verified_emp_tax,
            is_h2a_only,
            enterprise_tag: l
                .enterprise_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
    }

    let verified_batch = bomcad_erp_kernel::tax_payroll::verify_payroll_batch(&verified_lines)
        .map_err(|err| match err {
            bomcad_erp_kernel::tax_payroll::PayrollError::NonPositiveExpense => ErpError::Validation(format!(
                "payroll batch '{batch_id}' total payroll expense must be positive"
            )),
            other => ErpError::Validation(format!(
                "payroll batch '{batch_id}' verification failed: {other:?}"
            )),
        })?;
    let total_gross_wages =
        minor_u128_to_decimal(verified_batch.total_gross_wages(), scale, "total_gross_wages")?;
    let total_fica_subject_wages = minor_u128_to_decimal(
        verified_batch.total_fica_subject_wages(),
        scale,
        "total_fica_subject_wages",
    )?;
    let total_h2a_exempt_wages = minor_u128_to_decimal(
        verified_batch.total_h2a_exempt_wages(),
        scale,
        "total_h2a_exempt_wages",
    )?;
    let total_employer_taxes = minor_u128_to_decimal(
        verified_batch.total_employer_taxes(),
        scale,
        "total_employer_taxes",
    )?;
    let total_employee_withholdings = minor_u128_to_decimal(
        verified_batch.total_employee_withholdings(),
        scale,
        "total_employee_withholdings",
    )?;
    let total_net_pay =
        minor_u128_to_decimal(verified_batch.total_net_pay(), scale, "total_net_pay")?;
    let total_payroll_expense = minor_u128_to_decimal(
        verified_batch.total_employer_cost(),
        scale,
        "total_payroll_expense",
    )?;
    let _ = (verified_batch.line_count(), total_payroll_expense);

    let employer_tax_exp_acct = if is_ag_farm_profile && total_employer_taxes > Decimal::ZERO {
        farm_employer_tax_account(ws, &catalog, &req.sign_off)?
    } else {
        payroll_exp_acct.clone()
    };
    let norm_form: String = req
        .payroll_form
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let explicit_form_943 = match norm_form.as_str() {
        "" | "941" | "form941" => false,
        "943" | "form943" => true,
        _ => {
            return Err(ErpError::Validation(format!(
                "unsupported payroll_form '{}' (expected '941' / 'Form 941' or '943' / 'Form 943')",
                req.payroll_form.trim(),
            )));
        }
    };
    let is_form_943 = req.is_agricultural_form_943 || has_any_h2a || explicit_form_943;
    let effective_form = if is_form_943 { "943" } else { "941" }.to_string();

    let mut je_lines = Vec::new();
    for nl in &normalized_lines {
        if nl.fica_wages > Decimal::ZERO {
            let mut dims = DimensionTags::new()
                .with_tax_line_hint(if is_form_943 {
                    "Schedule F Line 22 (Form 943 FICA-Subject Agricultural Wages)"
                } else {
                    "Schedule C Line 26 (Form 941 Wages)"
                })
                .with_custom("payroll_form", &effective_form)
                .with_custom("h2a_exempt", "false");
            if let Some(ref ent) = nl.enterprise_tag {
                dims = dims.with_enterprise(ent.clone());
            }
            let mut l = JournalLine::debit(
                payroll_exp_acct.clone(),
                nl.fica_wages,
                ccy,
                format!(
                    "Payroll gross wages [Form {effective_form}] ({}..{}) - CC {}",
                    req.pay_period_start, req.pay_period_end, nl.cost_center
                ),
            )
            .with_dimensions(dims);
            l.cost_center = Some(nl.cost_center.clone());
            je_lines.push(l);
        }
        if nl.h2a_wages > Decimal::ZERO {
            let mut dims = DimensionTags::new()
                .with_tax_line_hint("Schedule F Line 22 (Form 943 H-2A FICA-Exempt Wages)")
                .with_custom("payroll_form", "943")
                .with_custom("h2a_exempt", "true");
            if let Some(ref ent) = nl.enterprise_tag {
                dims = dims.with_enterprise(ent.clone());
            }
            let mut l = JournalLine::debit(
                payroll_exp_acct.clone(),
                nl.h2a_wages,
                ccy,
                format!(
                    "H-2A agricultural wages (FICA-exempt Form 943) ({}..{}) - CC {}",
                    req.pay_period_start, req.pay_period_end, nl.cost_center
                ),
            )
            .with_dimensions(dims);
            l.cost_center = Some(nl.cost_center.clone());
            je_lines.push(l);
        }
        if nl.employer_taxes > Decimal::ZERO {
            let mut dims = DimensionTags::new()
                .with_tax_line_hint(if is_form_943 || is_ag_farm_profile {
                    "Schedule F Line 29 (Form 943 Employer Payroll Taxes)"
                } else {
                    "Schedule C Line 23 (Form 941 Employer Payroll Taxes)"
                })
                .with_custom("payroll_form", &effective_form)
                .with_custom("h2a_exempt", if nl.is_h2a_only { "true" } else { "false" });
            if let Some(ref ent) = nl.enterprise_tag {
                dims = dims.with_enterprise(ent.clone());
            }
            let mut l = JournalLine::debit(
                employer_tax_exp_acct.clone(),
                nl.employer_taxes,
                ccy,
                format!(
                    "Employer payroll taxes [Form {effective_form}] ({}..{}) - CC {}",
                    req.pay_period_start, req.pay_period_end, nl.cost_center
                ),
            )
            .with_dimensions(dims);
            l.cost_center = Some(nl.cost_center.clone());
            je_lines.push(l);
        }
    }

    if total_employee_withholdings > Decimal::ZERO {
        je_lines.push(JournalLine::credit(
            accounts::WITHHOLDING_TAX_PAYABLE,
            total_employee_withholdings,
            ccy,
            format!("Employee payroll withholdings [Form {effective_form}] - batch {batch_id}"),
        ));
    }
    if total_employer_taxes > Decimal::ZERO {
        // Strictly credit 2230 EMPLOYER_PAYROLL_TAX_PAYABLE rather than 2200 TAX_PAYABLE (Sales Tax).
        je_lines.push(JournalLine::credit(
            accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
            total_employer_taxes,
            ccy,
            format!("Employer payroll tax payable [Form {effective_form}] - batch {batch_id}"),
        ));
    }
    if total_net_pay > Decimal::ZERO {
        je_lines.push(JournalLine::credit(
            bank_acct.code.clone(),
            total_net_pay,
            ccy,
            format!("Net payroll cash clearing [Form {effective_form}] - batch {batch_id}"),
        ));
    }

    let je_id = format!("PAYROLL-{batch_id}");
    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: req.posting_date,
        document_date: req.posting_date,
        period: FiscalPeriod::from_date(req.posting_date),
        reference: format!("PAYROLL:{batch_id}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };

    let total_tax_remit = total_employee_withholdings + total_employer_taxes;
    if let Some(ev) = existing_prior {
        let mut prev: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        let expected_remit_present = req.tax_remittance_date.is_some() && total_tax_remit > Decimal::ZERO;
        let same_metadata = prev.payroll_form == effective_form
            && prev.is_agricultural_form_943 == is_form_943
            && prev.total_gross_wages == total_gross_wages
            && prev.total_fica_subject_wages == total_fica_subject_wages
            && prev.total_h2a_exempt_wages == total_h2a_exempt_wages
            && prev.total_employer_taxes == total_employer_taxes
            && prev.total_employee_withholdings == total_employee_withholdings
            && prev.total_net_pay == total_net_pay
            && prev.tax_remittance_journal_id.is_some() == expected_remit_present;
        let same_remit_date = match (prev.tax_remittance_journal_id.as_deref(), req.tax_remittance_date) {
            (Some(remit_je_id), Some(want_date)) => crate::accounts::find_existing_journal(ws, remit_je_id)?
                .is_some_and(|je| je.entry.posting_date == want_date),
            (None, None) => true,
            (None, Some(_)) => total_tax_remit.is_zero(),
            (Some(_), None) => false,
        };
        let same_lines = crate::accounts::find_existing_journal(ws, &prev.payroll_journal_id)?
            .is_some_and(|stored| {
                if stored.entry.posting_date != req.posting_date {
                    return false;
                }
                let fp = |j: &JournalEntry| {
                    let mut rows: Vec<(String, Decimal, Decimal, Option<String>, Option<String>, String)> = j
                        .lines
                        .iter()
                        .map(|l| {
                            (
                                l.account.as_str().to_string(),
                                l.debit,
                                l.credit,
                                l.cost_center.as_ref().map(|c| c.as_str().to_string()),
                                l.dimensions.as_ref().and_then(|d| d.enterprise.clone()),
                                l.memo.clone(),
                            )
                        })
                        .collect();
                    rows.sort();
                    rows
                };
                fp(&stored.entry) == fp(&entry)
            });
        if !same_metadata || !same_remit_date || !same_lines {
            return Err(ErpError::Validation(format!(
                "payroll batch '{batch_id}' already exists with different dates, form, allocations, amounts, or remittance details; use a new batch_id or reverse the prior batch"
            )));
        }
        prev.idempotent_replay = true;
        prev.is_reversed =
            reversed_journal_entry_ids_through(ws, None)?.contains(&prev.payroll_journal_id);
        return Ok(prev);
    }

    let engine = build_finance_engine(ws)?;
    let (posted_pr, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let mirror_payload = PayrollImportedEventMirror {
        batch_id: batch_id.to_string(),
        journal_entry_id: je_id.clone(),
        pay_period_start: req.pay_period_start,
        pay_period_end: req.pay_period_end,
        posting_date: req.posting_date,
        currency: ccy,
        payroll_form: effective_form.clone(),
        is_agricultural_form_943: is_form_943,
        employer_tax_liability_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE.to_string(),
        total_gross_wages,
        total_fica_subject_wages,
        total_h2a_exempt_wages,
        total_employer_taxes,
        total_employee_withholdings,
        total_net_pay,
        cost_center_count: normalized_lines.len(),
    };
    let mut pr_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "journal",
        batch_id,
        "payroll.imported",
        serde_json::to_value(&mirror_payload)?,
    )
    .with_occurred_at(date_to_utc(req.posting_date));
    pr_ev.causation_id = Some(posted_pr.event_id);

    // Stage optional tax remittance journal before appending ANY event so a closed remittance
    // period rolls back cleanly with zero partial wage postings.
    let mut batch_events = vec![je_ev, pr_ev];
    let mut remit_je_id = None;
    if let Some(remit_date) = req.tax_remittance_date
        && total_tax_remit > Decimal::ZERO
    {
        let mut remit_lines = Vec::new();
        if total_employee_withholdings > Decimal::ZERO {
            remit_lines.push(JournalLine::debit(
                accounts::WITHHOLDING_TAX_PAYABLE,
                total_employee_withholdings,
                ccy,
                format!("Remit employee payroll withholdings ({batch_id})"),
            ));
        }
        if total_employer_taxes > Decimal::ZERO {
            remit_lines.push(JournalLine::debit(
                accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
                total_employer_taxes,
                ccy,
                format!("Remit employer payroll taxes ({batch_id})"),
            ));
        }
        remit_lines.push(JournalLine::credit(
            bank_acct.code.clone(),
            total_tax_remit,
            ccy,
            format!("Payroll tax remittance bank debit ({batch_id})"),
        ));
        let remit_je = JournalEntry {
            id: format!("PAYROLL-TAX-{batch_id}"),
            company: ws.company().clone(),
            posting_date: remit_date,
            document_date: remit_date,
            period: FiscalPeriod::from_date(remit_date),
            reference: format!("PAYROLL-TAX:{batch_id}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: remit_lines,
            posted_by: actor.id.clone(),
        };
        let (posted_remit, remit_ev) = engine.prepare_journal(ws.store(), &actor, remit_je)?;
        remit_je_id = Some(posted_remit.entry.id);
        batch_events.push(remit_ev);
    }

    let boundary_note = if is_form_943 {
        "External agricultural payroll journal import (IRS Form 943 / H-2A FICA-exempt split; employer payroll taxes routed to 2230). Wage calculation, direct deposit, and W-2/943 filings remain with the external payroll provider."
    } else {
        "External payroll journal import only (employer payroll taxes routed to 2230) — wage calculation, direct deposit transmission, and W-2/941 tax filings remain with the external payroll provider."
    };

    let summary = PayrollImportSummary {
        batch_id: batch_id.to_string(),
        provider_name: req.provider_name,
        idempotent_replay: false,
        payroll_journal_id: posted_pr.entry.id,
        tax_remittance_journal_id: remit_je_id,
        payroll_form: effective_form,
        is_agricultural_form_943: is_form_943,
        employer_tax_liability_account: AccountCode::from(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE),
        total_gross_wages,
        total_fica_subject_wages,
        total_h2a_exempt_wages,
        total_employer_taxes,
        total_employee_withholdings,
        total_net_pay,
        total_tax_remittance: total_tax_remit,
        warnings,
        provider_boundary_note: boundary_note.to_string(),
        is_reversed: false,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_payroll",
        batch_id,
        "books.payroll_imported",
        serde_json::to_value(&summary)?,
    )
    .with_occurred_at(date_to_utc(req.posting_date));
    batch_events.push(ev);
    ws.store().append(&batch_events)?;
    Ok(summary)
}

/// Reverses a previously imported payroll register (and its tax remittance journal if present).
pub fn reverse_payroll_register(
    ws: &BooksWorkspace,
    req: ReversePayrollRequest,
) -> ErpResult<Vec<String>> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payroll.reverse")?;
    let batch_id = req.batch_id.trim();
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        aggregate_id: Some(batch_id.to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;
    let ev = prior
        .into_iter()
        .next()
        .ok_or_else(|| ErpError::NotFound(format!("payroll batch '{batch_id}' not found")))?;
    let summary: PayrollImportSummary = serde_json::from_value(ev.payload)?;
    let engine = build_finance_engine(ws)?;
    let mut rev_ids = Vec::new();
    let mut batch: Vec<EventEnvelope> = Vec::new();
    let (r1, ev1) = engine.prepare_journal_reversal(
        ws.store(),
        &actor,
        ws.company(),
        &summary.payroll_journal_id,
        req.reversal_date,
        None,
    )?;
    rev_ids.push(r1.entry.id);
    batch.push(ev1);
    if let Some(ref tax_je) = summary.tax_remittance_journal_id {
        let (r2, ev2) = engine.prepare_journal_reversal(
            ws.store(),
            &actor,
            ws.company(),
            tax_je,
            req.reversal_date,
            None,
        )?;
        rev_ids.push(r2.entry.id);
        batch.push(ev2);
    }
    ws.store().append(&batch)?;
    Ok(rev_ids)
}

fn reversed_journal_entry_ids_through(
    ws: &BooksWorkspace,
    through: Option<NaiveDate>,
) -> ErpResult<BTreeSet<String>> {
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let rev_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    for ev in rev_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
            && through.is_none_or(|cutoff| je.posting_date <= cutoff)
            && let Some(orig) = je.reverses_entry_id
        {
            reversed_je_ids.insert(orig);
        }
    }
    Ok(reversed_je_ids)
}

/// Returns net GL employer payroll tax expense posted via imported payroll journals during
/// `from..=to`, keyed by GL expense account code.
pub(crate) fn payroll_journal_employer_taxes_by_account(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<BTreeMap<AccountCode, Decimal>> {
    let engine = build_finance_engine(ws)?;
    let journals = engine.load_journal_entries(ws.store(), ws.company())?;
    let mut by_acct: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for je in journals {
        if je.posting_date < from || je.posting_date > to {
            continue;
        }
        for line in je.lines {
            if line
                .dimensions
                .as_ref()
                .is_some_and(|d| d.custom.contains_key("payroll_form"))
                && line.memo.contains("Employer payroll taxes")
            {
                let net = line.functional_debit - line.functional_credit;
                if !net.is_zero() {
                    *by_acct.entry(line.account).or_insert(Decimal::ZERO) += net;
                }
            }
        }
    }
    Ok(by_acct)
}

/// Lists all imported payroll registers in the books.
pub fn list_payroll_imports(ws: &BooksWorkspace) -> ErpResult<Vec<PayrollImportSummary>> {
    let reversed_je_ids = reversed_journal_entry_ids_through(ws, None)?;
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::with_capacity(events.len());
    for ev in events {
        let mut item: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        item.is_reversed = reversed_je_ids.contains(&item.payroll_journal_id);
        out.push(item);
    }
    Ok(out)
}

/// Aggregates unreversed payroll imports for `tax_year` separating Form 941, Form 943, and
/// IRC § 3121(b)(1) FICA-exempt H-2A wages.
pub fn payroll_tax_filing_summary(
    ws: &BooksWorkspace,
    tax_year: i32,
) -> ErpResult<PayrollAnnualFilingSummary> {
    let year_end = NaiveDate::from_ymd_opt(tax_year, 12, 31)
        .ok_or_else(|| ErpError::Validation(format!("invalid tax_year {tax_year}")))?;
    let reversed_je_ids = reversed_journal_entry_ids_through(ws, Some(year_end))?;

    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;

    let mut summary = PayrollAnnualFilingSummary {
        tax_year,
        batch_count: 0,
        form_941_batch_count: 0,
        form_943_batch_count: 0,
        total_gross_wages: Decimal::ZERO,
        total_fica_subject_wages: Decimal::ZERO,
        total_h2a_exempt_wages: Decimal::ZERO,
        total_employer_taxes: Decimal::ZERO,
        total_employee_withholdings: Decimal::ZERO,
        total_net_pay: Decimal::ZERO,
        form_941_gross_wages: Decimal::ZERO,
        form_941_fica_subject_wages: Decimal::ZERO,
        form_943_gross_wages: Decimal::ZERO,
        form_943_fica_subject_wages: Decimal::ZERO,
    };

    for ev in events {
        if ev.occurred_at.date_naive().year() != tax_year {
            continue;
        }
        let item: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        if reversed_je_ids.contains(&item.payroll_journal_id) {
            continue;
        }
        summary.batch_count += 1;
        let fica = if item.total_fica_subject_wages.is_zero()
            && item.total_h2a_exempt_wages.is_zero()
            && item.total_gross_wages > Decimal::ZERO
        {
            item.total_gross_wages
        } else {
            item.total_fica_subject_wages
        };
        if item.is_agricultural_form_943 || item.payroll_form == "943" {
            summary.form_943_batch_count += 1;
            summary.form_943_gross_wages += item.total_gross_wages;
            summary.form_943_fica_subject_wages += fica;
        } else {
            summary.form_941_batch_count += 1;
            summary.form_941_gross_wages += item.total_gross_wages;
            summary.form_941_fica_subject_wages += fica;
        }
        summary.total_gross_wages += item.total_gross_wages;
        summary.total_fica_subject_wages += fica;
        summary.total_h2a_exempt_wages += item.total_h2a_exempt_wages;
        summary.total_employer_taxes += item.total_employer_taxes;
        summary.total_employee_withholdings += item.total_employee_withholdings;
        summary.total_net_pay += item.total_net_pay;
    }

    Ok(summary)
}

// ============================================================================
// 3. IRS Form 4136 Fuel Tax Credit Tracking (Off-Road Dyed Diesel vs Highway)
// ============================================================================

/// Fuel classification for IRS Form 4136 (Credit for Federal Tax Paid on Fuels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FuelKind {
    /// Tax-free dyed off-road diesel (no federal excise paid at rack -> $0.00 Form 4136 credit).
    DyedOffRoadDiesel,
    /// Tax-paid clear/undyed diesel used off-road on farm/equipment ($0.243/gal Form 4136 credit).
    UndyedOffRoadDiesel,
    /// On-road highway diesel for licensed trucks ($0.00 Form 4136 credit).
    HighwayDiesel,
    /// Tax-paid gasoline used off-road on farm/mowers/equipment ($0.183/gal Form 4136 credit).
    OffRoadGasoline,
    /// On-road highway gasoline for licensed pickups/trucks ($0.00 Form 4136 credit).
    HighwayGasoline,
}

impl FuelKind {
    fn from_tag(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dyed_off_road_diesel" | "dyed_diesel" | "off_road_dyed_diesel" => {
                Some(Self::DyedOffRoadDiesel)
            }
            "undyed_off_road_diesel" | "clear_off_road_diesel" | "off_road_diesel" => {
                Some(Self::UndyedOffRoadDiesel)
            }
            "highway_diesel" | "on_road_diesel" => Some(Self::HighwayDiesel),
            "off_road_gasoline" | "off_road_gas" => Some(Self::OffRoadGasoline),
            "highway_gasoline" | "on_road_gasoline" | "highway_gas" => Some(Self::HighwayGasoline),
            _ => None,
        }
    }

    fn as_tag(self) -> &'static str {
        match self {
            Self::DyedOffRoadDiesel => "dyed_off_road_diesel",
            Self::UndyedOffRoadDiesel => "undyed_off_road_diesel",
            Self::HighwayDiesel => "highway_diesel",
            Self::OffRoadGasoline => "off_road_gasoline",
            Self::HighwayGasoline => "highway_gasoline",
        }
    }
}

/// Request to log a fuel purchase (gallons + fuel class) for IRS Form 4136 tracking,
/// optionally posting a balanced `Dr 6400 Fuel & Oil / Cr paid_from_account` journal entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordFuelPurchaseRequest {
    pub purchase_id: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub vendor_name: String,
    pub fuel_kind: FuelKind,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub gallons: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub total_cost: Decimal,
    /// True for Type of Use 1 (farming); false for Type of Use 2 (off-highway business).
    #[serde(default = "default_true_flag")]
    pub farming_use: bool,
    /// When `true` and `linked_journal_id` is `None`, posts `Dr 6400 / Cr paid_from_account`.
    #[serde(default)]
    pub post_to_ledger: bool,
    #[serde(default = "default_checking_acct")]
    pub paid_from_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_true_flag() -> bool {
    true
}

/// Recorded fuel purchase entry persisted in `books_fuel_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuelPurchaseRecord {
    pub purchase_id: String,
    pub date: NaiveDate,
    pub vendor_name: String,
    pub fuel_kind: FuelKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_per_gallon: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    pub farming_use: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    pub notes: String,
}

/// Annual Form 4136 off-road vs highway fuel gallons and refundable credit summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuelTaxCreditSummary {
    pub tax_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub dyed_off_road_diesel_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub undyed_off_road_diesel_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub off_road_gasoline_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub highway_diesel_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub highway_gasoline_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gallons: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_fuel_spend: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub undyed_diesel_credit_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gasoline_credit_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_form_4136_credit: Decimal,
    pub purchase_count: usize,
    pub compliance_note: String,
}

/// Records a fuel purchase for Form 4136 off-road dyed diesel vs highway fuel tracking
/// (idempotent by `purchase_id`).
pub fn record_fuel_purchase(
    ws: &BooksWorkspace,
    req: RecordFuelPurchaseRequest,
) -> ErpResult<FuelPurchaseRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.fuel.record")?;
    let pid = req.purchase_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("purchase_id must not be empty".into()));
    }
    if req.gallons <= Decimal::ZERO {
        return Err(ErpError::Validation("fuel gallons must be positive".into()));
    }
    let ccy = ws.currency();
    let total_cost = round_ccy(req.total_cost, ccy);
    if total_cost < Decimal::ZERO {
        return Err(ErpError::Validation(
            "fuel total_cost cannot be negative".into(),
        ));
    }

    let existing = list_fuel_purchases(ws, None)?;
    if let Some(prev) = existing.into_iter().find(|f| f.purchase_id == pid) {
        return Ok(prev);
    }

    let gallons = req.gallons.round_dp(3);
    let price_per_gallon = if gallons > Decimal::ZERO {
        (total_cost / gallons).round_dp(4)
    } else {
        Decimal::ZERO
    };

    let mut linked_je_id = req
        .linked_journal_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if req.post_to_ledger && linked_je_id.is_none() && total_cost > Decimal::ZERO {
        let fuel_acct = resolve_account_by_role(ws, AccountRole::Fuel, accounts::FUEL_OIL_EXPENSE)?;
        let pre_catalog = load_accounts_catalog(ws)?;
        if !pre_catalog.contains_key(&fuel_acct) {
            ensure_system_books_account(
                ws,
                &req.sign_off,
                fuel_acct.as_str(),
                "Gasoline, Fuel & Oil",
                AccountType::Expense,
                AccountRole::Fuel,
                Some("Schedule F Line 19 / Form 4136 Fuel"),
            )?;
        }
        let catalog = load_accounts_catalog(ws)?;
        let pay_acct = require_active_account(&catalog, &req.paid_from_account)?;
        let je_id = format!("FUEL-{pid}");
        let mut dims = DimensionTags::new()
            .with_tax_line_hint("Schedule F Line 19 / Form 4136 Fuel")
            .with_custom("fuel_kind", req.fuel_kind.as_tag())
            .with_custom("fuel_gallons", gallons.to_string());
        if let Some(ref ent) = req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            dims = dims.with_enterprise(*ent);
        }
        let vendor = if req.vendor_name.trim().is_empty() {
            "Fuel Supplier"
        } else {
            req.vendor_name.trim()
        };
        let memo = format!(
            "Fuel purchase {} ({}, {} gal) - {}",
            pid,
            req.fuel_kind.as_tag(),
            gallons,
            vendor
        );
        let entry = JournalEntry {
            id: je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("FUEL:{pid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(fuel_acct, total_cost, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(pay_acct.code, total_cost, ccy, memo),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        linked_je_id = Some(posted.entry.id);
    }

    let rec = FuelPurchaseRecord {
        purchase_id: pid.to_string(),
        date: req.date,
        vendor_name: req.vendor_name.trim().to_string(),
        fuel_kind: req.fuel_kind,
        gallons,
        price_per_gallon,
        total_cost,
        farming_use: req.farming_use,
        linked_journal_id: linked_je_id,
        enterprise_tag: req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fuel_log",
        pid,
        "books.fuel_purchase_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Lists recorded fuel purchases, optionally filtered to a single `tax_year`.
pub fn list_fuel_purchases(
    ws: &BooksWorkspace,
    tax_year: Option<i32>,
) -> ErpResult<Vec<FuelPurchaseRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fuel_log".to_string()),
        event_type: Some("books.fuel_purchase_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: FuelPurchaseRecord = serde_json::from_value(ev.payload)?;
        if tax_year.is_none_or(|yr| rec.date.year() == yr) {
            out.push(rec);
        }
    }
    Ok(out)
}

/// Summarizes IRS Form 4136 off-road dyed diesel, tax-paid off-road undyed diesel/gasoline, and
/// highway fuel gallons for `tax_year`, computing the estimated Form 4136 credit.
///
/// Aggregates both explicit `books_fuel_log` entries and any unreversed GL journal lines carrying
/// `DimensionTags.custom["fuel_kind"]` + `custom["fuel_gallons"]` (deduplicated by journal ID).
pub fn fuel_tax_credit_summary(
    ws: &BooksWorkspace,
    tax_year: i32,
) -> ErpResult<FuelTaxCreditSummary> {
    let (summary, _) = fuel_activity(ws, crate::types::calendar_year(tax_year)?)?;
    Ok(summary)
}

pub(crate) fn fuel_activity(
    ws: &BooksWorkspace,
    dates: std::ops::RangeInclusive<NaiveDate>,
) -> ErpResult<(FuelTaxCreditSummary, Vec<FuelPurchaseRecord>)> {
    let tax_year = dates.end().year();
    let mut purchases = Vec::new();
    let mut dyed_diesel = Decimal::ZERO;
    let mut undyed_off_road_diesel = Decimal::ZERO;
    let mut off_road_gasoline = Decimal::ZERO;
    let mut highway_diesel = Decimal::ZERO;
    let mut highway_gasoline = Decimal::ZERO;
    let mut total_spend = Decimal::ZERO;
    let mut purchase_count = 0usize;
    let mut seen_je_ids: BTreeSet<String> = BTreeSet::new();

    // Collect reversed journals so voided/reversed fuel entries are excluded.
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let rev_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    for ev in rev_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
            if let Some(orig) = je.reverses_entry_id {
                reversed_je_ids.insert(orig);
            }
        }
    }

    let add_bucket = |kind: FuelKind,
                      gal: Decimal,
                      dyed: &mut Decimal,
                      undyed: &mut Decimal,
                      off_gas: &mut Decimal,
                      hwy_diesel: &mut Decimal,
                      hwy_gas: &mut Decimal| {
        match kind {
            FuelKind::DyedOffRoadDiesel => *dyed += gal,
            FuelKind::UndyedOffRoadDiesel => *undyed += gal,
            FuelKind::OffRoadGasoline => *off_gas += gal,
            FuelKind::HighwayDiesel => *hwy_diesel += gal,
            FuelKind::HighwayGasoline => *hwy_gas += gal,
        }
    };

    for rec in list_fuel_purchases(ws, None)? {
        if !dates.contains(&rec.date) {
            continue;
        }
        if let Some(ref je_id) = rec.linked_journal_id {
            if reversed_je_ids.contains(je_id) {
                continue;
            }
            seen_je_ids.insert(je_id.clone());
        }
        add_bucket(
            rec.fuel_kind,
            rec.gallons,
            &mut dyed_diesel,
            &mut undyed_off_road_diesel,
            &mut off_road_gasoline,
            &mut highway_diesel,
            &mut highway_gasoline,
        );
        total_spend += rec.total_cost;
        purchase_count += 1;
        purchases.push(rec);
    }

    // Also include any unreversed GL journal lines tagged with `fuel_kind` + `fuel_gallons`
    // that were posted outside `record_fuel_purchase` (e.g., via bills, checks, or receipts).
    let je_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.posted".to_string()),
        ..Default::default()
    })?;
    for ev in je_events {
        let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) else {
            continue;
        };
        if !dates.contains(&je.posting_date)
            || reversed_je_ids.contains(&je.id)
            || seen_je_ids.contains(&je.id)
        {
            continue;
        }
        for line in &je.lines {
            if line.debit <= Decimal::ZERO {
                continue;
            }
            let Some(ref dims) = line.dimensions else {
                continue;
            };
            let Some(kind_str) = dims.custom.get("fuel_kind") else {
                continue;
            };
            let Some(gal_str) = dims.custom.get("fuel_gallons") else {
                continue;
            };
            if let (Some(kind), Ok(gal)) = (FuelKind::from_tag(kind_str), gal_str.trim().parse::<Decimal>()) {
                if gal > Decimal::ZERO {
                    add_bucket(
                        kind,
                        gal.round_dp(3),
                        &mut dyed_diesel,
                        &mut undyed_off_road_diesel,
                        &mut off_road_gasoline,
                        &mut highway_diesel,
                        &mut highway_gasoline,
                    );
                    total_spend += line.functional_debit;
                    purchase_count += 1;
                }
            }
        }
    }

    let undyed_diesel_rate: Decimal = FORM_4136_UNDYED_DIESEL_RATE
        .parse()
        .expect("valid decimal");
    let gasoline_rate: Decimal = FORM_4136_GASOLINE_RATE.parse().expect("valid decimal");
    let credit = round_ccy(
        undyed_off_road_diesel * undyed_diesel_rate + off_road_gasoline * gasoline_rate,
        Currency::USD,
    );
    let total_gallons = (dyed_diesel
        + undyed_off_road_diesel
        + off_road_gasoline
        + highway_diesel
        + highway_gasoline)
        .round_dp(3);

    let summary = FuelTaxCreditSummary {
        tax_year,
        dyed_off_road_diesel_gallons: dyed_diesel.round_dp(3),
        undyed_off_road_diesel_gallons: undyed_off_road_diesel.round_dp(3),
        off_road_gasoline_gallons: off_road_gasoline.round_dp(3),
        highway_diesel_gallons: highway_diesel.round_dp(3),
        highway_gasoline_gallons: highway_gasoline.round_dp(3),
        total_gallons,
        total_fuel_spend: round_ccy(total_spend, ws.currency()),
        undyed_diesel_credit_rate: undyed_diesel_rate,
        gasoline_credit_rate: gasoline_rate,
        estimated_form_4136_credit: credit,
        purchase_count,
        compliance_note: "IRS Form 4136: tax-paid undyed off-road diesel earns $0.243/gal and off-road gasoline $0.183/gal; the $0.001/gal LUST tax is not refundable. Dyed diesel is bought free of federal excise tax and earns no credit. Highway fuel is ineligible.".to_string(),
    };
    Ok((summary, purchases))
}

fn farm_employer_tax_account(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    sign_off: &ActionSignOff,
) -> ErpResult<AccountCode> {
    let mapped = catalog.values().filter(|account| {
        account.active
            && account.account_type == AccountType::Expense
            && account.tax_line_hint.as_deref().and_then(extract_schedule_f_line_key).as_deref()
                == Some("29")
    });
    if let Some(account) = mapped.min_by_key(|account| account.code.as_str() != "6290") {
        return Ok(account.code.clone());
    }

    let code = (6290..=6999)
        .map(|n| n.to_string())
        .find(|code| {
            !catalog.contains_key(&AccountCode::from(code.as_str()))
                && (code == "6290" || bomcad_master::ag_farm_template_account(code).is_none())
        })
        .ok_or_else(|| ErpError::Validation(
            "Assign an active expense account to Schedule F line 29 before importing payroll.".into(),
        ))?;
    let account = create_account(
        ws,
        CreateAccountRequest {
            code,
            name: "Employer Payroll Taxes".into(),
            account_type: AccountType::Expense,
            role: AccountRole::Expense,
            tax_line_hint: Some(FARM_TAX_LINE.into()),
            sign_off: sign_off.clone(),
        },
    )?;
    Ok(account.code)
}

fn is_payroll_liability_account(acct: &crate::accounts::BooksAccount) -> bool {
    if !acct.active || acct.account_type != AccountType::Liability {
        return false;
    }
    let lower = acct.name.to_ascii_lowercase();
    let looks_like_non_payroll_tax = lower.contains("sales tax")
        || lower.contains("use tax")
        || lower.contains("vat")
        || lower.contains("gst")
        || lower.contains("hst")
        || lower.contains("excise");
    let looks_like_payroll = acct.role == AccountRole::PayrollLiability
        || lower.contains("payroll")
        || lower.contains("withhold")
        || lower.contains("fica")
        || lower.contains("futa")
        || lower.contains("suta")
        || lower.contains("941")
        || lower.contains("943")
        || lower.contains("wage");
    if looks_like_non_payroll_tax && !looks_like_payroll {
        return false;
    }
    looks_like_payroll
}

/// Ensures a standard Books account exists in the company's Chart of Accounts.
pub(crate) fn ensure_system_books_account(
    ws: &BooksWorkspace,
    sign_off: &ActionSignOff,
    code: &str,
    name: &str,
    account_type: AccountType,
    role: AccountRole,
    tax_line_hint: Option<&str>,
) -> ErpResult<()> {
    let catalog = load_accounts_catalog(ws)?;
    if catalog.contains_key(&AccountCode::from(code)) {
        return Ok(());
    }
    let _ = create_account(
        ws,
        CreateAccountRequest {
            code: code.to_string(),
            name: name.to_string(),
            account_type,
            role,
            tax_line_hint: tax_line_hint.map(ToOwned::to_owned),
            sign_off: sign_off.clone(),
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use tempfile::TempDir;

    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::workspace::{CompanyDetails, testing};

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

    fn books() -> (TempDir, BooksWorkspace) {
        let tmp = TempDir::new().unwrap();
        let ws = testing::books(
            tmp.path().join("tax"),
            CompanyDetails {
                company_code: "FARM01".into(),
                legal_name: "Voss Family Farms LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                tax_id: Some("47-5544332".into()),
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
                entry_id: "INIT-1".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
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
    fn persisted_tax_profile_and_category_taxability_work_without_transient_nexus() {
        let (_tmp, ws) = books();

        // Persist CA, OH, TX, NE, WI nexus once into the books.
        let saved = upsert_tax_profile(
            &ws,
            UpsertTaxProfileRequest {
                nexus_states: vec!["CA".into(), "OH".into(), "TX".into(), "NE".into(), "WI".into()],
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(saved.nexus_states, vec!["CA", "NE", "OH", "TX", "WI"]);

        let loaded = get_tax_profile(&ws).unwrap();
        assert_eq!(loaded.nexus_states, vec!["CA", "NE", "OH", "TX", "WI"]);

        // Quote without passing transient `nexus_states` — uses persisted TaxProfile.
        // 1. CA San Francisco lawn mowing = EXEMPT (0%)
        let ca_lawn = calculate_bounded_us_tax(
            &ws,
            BoundedUsTaxV2Request {
                date: d(2026, 6, 15),
                ship_to_state: "CA".into(),
                ship_to_city: "San Francisco".into(),
                ship_to_postal_code: "94107".into(),
                ship_to_country: "US".into(),
                subtotal: dec("400.00"),
                item_category: Some(TaxableCategory::LawnCareMaintenance),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(ca_lawn.supported);
        assert_eq!(ca_lawn.tax_total, Decimal::ZERO);

        // 2. OH Columbus lawn care = TAXABLE (7.5%)
        let oh_lawn = calculate_bounded_us_tax(
            &ws,
            BoundedUsTaxV2Request {
                date: d(2026, 6, 15),
                ship_to_state: "OH".into(),
                ship_to_city: "Columbus".into(),
                ship_to_postal_code: "43215".into(),
                ship_to_country: "US".into(),
                subtotal: dec("400.00"),
                item_category: Some(TaxableCategory::LawnCareMaintenance),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(oh_lawn.supported);
        assert_eq!(oh_lawn.tax_total, dec("30.00"));

        // 3. NE Wahoo (68066) agricultural input = exempt (0%) vs retail goods = 5.5% (not Omaha 7%).
        let ne_ag = calculate_bounded_us_tax(
            &ws,
            BoundedUsTaxV2Request {
                date: d(2026, 6, 15),
                ship_to_state: "NE".into(),
                ship_to_city: "Wahoo".into(),
                ship_to_postal_code: "68066".into(),
                ship_to_country: "US".into(),
                subtotal: dec("10000.00"),
                item_category: Some(TaxableCategory::AgriculturalInput),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(ne_ag.supported);
        assert_eq!(ne_ag.tax_total, Decimal::ZERO);

        let ne_goods = calculate_bounded_us_tax(
            &ws,
            BoundedUsTaxV2Request {
                date: d(2026, 6, 15),
                ship_to_state: "NE".into(),
                ship_to_city: "Wahoo".into(),
                ship_to_postal_code: "68066".into(),
                ship_to_country: "US".into(),
                subtotal: dec("1000.00"),
                item_category: Some(TaxableCategory::TangibleGoods),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(ne_goods.supported);
        assert_eq!(ne_goods.tax_total, dec("55.00"));

        // 4. Unlisted CA city (Fresno 93721) tangible goods -> unsupported, not San Jose 9.375%.
        let fresno = calculate_bounded_us_tax(
            &ws,
            BoundedUsTaxV2Request {
                date: d(2026, 6, 15),
                ship_to_state: "CA".into(),
                ship_to_city: "Fresno".into(),
                ship_to_postal_code: "93721".into(),
                ship_to_country: "US".into(),
                subtotal: dec("1000.00"),
                item_category: Some(TaxableCategory::TangibleGoods),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!fresno.supported);
        assert!(!fresno.local_rate_verified);
        assert_eq!(fresno.state_baseline_rate, Some(dec("0.0725")));
    }

    #[test]
    fn form_943_h2a_payroll_routes_employer_taxes_to_2230_never_2200() {
        let (_tmp, ws) = books();
        let res = import_payroll_register(
            &ws,
            PayrollRegisterImportV2Request {
                batch_id: "FARM-2026-07".into(),
                provider_name: "AgPayroll Pro".into(),
                pay_period_start: d(2026, 7, 1),
                pay_period_end: d(2026, 7, 15),
                posting_date: d(2026, 7, 15),
                bank_account: "1100".into(),
                lines: vec![
                    PayrollLineV2Input {
                        cost_center: "CC-GRAIN".into(),
                        gross_wages: dec("3000.00"),
                        employer_taxes: dec("229.50"),
                        employee_withholdings: dec("500.00"),
                        net_pay: dec("2500.00"),
                        is_h2a_exempt: false,
                        h2a_exempt_wages: None,
                        enterprise_tag: Some("corn".into()),
                    },
                    PayrollLineV2Input {
                        cost_center: "CC-H2A-HARVEST".into(),
                        gross_wages: dec("4000.00"),
                        employer_taxes: dec("0.00"),
                        employee_withholdings: dec("0.00"),
                        net_pay: dec("4000.00"),
                        is_h2a_exempt: true,
                        h2a_exempt_wages: None,
                        enterprise_tag: Some("corn".into()),
                    },
                ],
                tax_remittance_date: None,
                payroll_form: "943".into(),
                is_agricultural_form_943: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        assert!(res.is_agricultural_form_943);
        assert_eq!(res.payroll_form, "943");
        assert_eq!(res.total_gross_wages, dec("7000.00"));
        assert_eq!(res.total_fica_subject_wages, dec("3000.00"));
        assert_eq!(res.total_h2a_exempt_wages, dec("4000.00"));
        assert_eq!(res.employer_tax_liability_account, AccountCode::from("2230"));

        // Verify Trial Balance: 2230 has $229.50 credit, 2220 has $500.00 credit, 2200 is $0.00.
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 7, 31))
            .unwrap();
        assert_eq!(-tb.account_debit_minus_credit(accounts::TAX_PAYABLE), Decimal::ZERO);
        assert_eq!(
            -tb.account_debit_minus_credit(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE),
            dec("229.50")
        );
        assert_eq!(
            -tb.account_debit_minus_credit(accounts::WITHHOLDING_TAX_PAYABLE),
            dec("500.00")
        );

        let annual = payroll_tax_filing_summary(&ws, 2026).unwrap();
        assert_eq!(annual.form_943_batch_count, 1);
        assert_eq!(annual.total_h2a_exempt_wages, dec("4000.00"));
        assert_eq!(annual.total_fica_subject_wages, dec("3000.00"));

        let listed_before = list_payroll_imports(&ws).unwrap();
        assert_eq!(listed_before.len(), 1);
        assert!(!listed_before[0].is_reversed);

        reverse_payroll_register(
            &ws,
            ReversePayrollRequest {
                batch_id: "FARM-2026-07".into(),
                reversal_date: d(2026, 7, 16),
                sign_off: owner(),
            },
        )
        .unwrap();

        let listed_after = list_payroll_imports(&ws).unwrap();
        assert_eq!(listed_after.len(), 1);
        assert!(listed_after[0].is_reversed);
        let annual_after = payroll_tax_filing_summary(&ws, 2026).unwrap();
        assert_eq!(annual_after.form_943_batch_count, 0);
        assert_eq!(annual_after.total_gross_wages, Decimal::ZERO);
    }

    #[test]
    fn form_4136_fuel_tax_credit_separates_dyed_undyed_and_highway_gallons() {
        let (_tmp, ws) = books();

        // 1. Dyed off-road diesel: 2,500 gal -> $0.00 Form 4136 credit (bought tax-free).
        record_fuel_purchase(
            &ws,
            RecordFuelPurchaseRequest {
                purchase_id: "FUEL-01".into(),
                date: d(2026, 4, 15),
                vendor_name: "Frontier Cooperative".into(),
                fuel_kind: FuelKind::DyedOffRoadDiesel,
                gallons: dec("2500"),
                total_cost: dec("8125.00"),
                farming_use: true,
                post_to_ledger: true,
                paid_from_account: "1100".into(),
                linked_journal_id: None,
                enterprise_tag: Some("corn".into()),
                notes: "Bulk dyed farm diesel".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Undyed clear diesel used off-road on combine: 1,000 gal -> $243.00 Form 4136 credit.
        record_fuel_purchase(
            &ws,
            RecordFuelPurchaseRequest {
                purchase_id: "FUEL-02".into(),
                date: d(2026, 10, 10),
                vendor_name: "Highway Pump".into(),
                fuel_kind: FuelKind::UndyedOffRoadDiesel,
                gallons: dec("1000"),
                total_cost: dec("3800.00"),
                farming_use: true,
                post_to_ledger: false,
                paid_from_account: "1100".into(),
                linked_journal_id: None,
                enterprise_tag: Some("soybeans".into()),
                notes: "Emergency clear diesel for combine".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. Off-road gasoline for farm ATV/auger: 200 gal -> $36.60 Form 4136 credit.
        record_fuel_purchase(
            &ws,
            RecordFuelPurchaseRequest {
                purchase_id: "FUEL-03".into(),
                date: d(2026, 5, 20),
                vendor_name: "Local Station".into(),
                fuel_kind: FuelKind::OffRoadGasoline,
                gallons: dec("200"),
                total_cost: dec("680.00"),
                farming_use: true,
                post_to_ledger: false,
                paid_from_account: "1100".into(),
                linked_journal_id: None,
                enterprise_tag: None,
                notes: "Off-road equipment gas".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Highway diesel for grain semi: 800 gal -> $0.00 credit.
        record_fuel_purchase(
            &ws,
            RecordFuelPurchaseRequest {
                purchase_id: "FUEL-04".into(),
                date: d(2026, 10, 22),
                vendor_name: "Truck Stop".into(),
                fuel_kind: FuelKind::HighwayDiesel,
                gallons: dec("800"),
                total_cost: dec("3120.00"),
                farming_use: false,
                post_to_ledger: false,
                paid_from_account: "1100".into(),
                linked_journal_id: None,
                enterprise_tag: None,
                notes: "On-road semi haul".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let sum = fuel_tax_credit_summary(&ws, 2026).unwrap();
        assert_eq!(sum.dyed_off_road_diesel_gallons, dec("2500.000"));
        assert_eq!(sum.undyed_off_road_diesel_gallons, dec("1000.000"));
        assert_eq!(sum.off_road_gasoline_gallons, dec("200.000"));
        assert_eq!(sum.highway_diesel_gallons, dec("800.000"));
        assert_eq!(sum.total_gallons, dec("4500.000"));
        assert_eq!(sum.estimated_form_4136_credit, dec("279.60")); // 1000*0.243 + 200*0.183
    }

    fn farm_books() -> (TempDir, BooksWorkspace) {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_master::MasterStore;
        use bomcad_platform_db::TenantDb;

        let tmp = TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&tmp.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("AG943");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            tmp.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "INIT-AG943".into(),
                date: d(2026, 1, 1),
                memo: "Opening farm cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        (tmp, ws)
    }

    fn harvest_payroll() -> PayrollRegisterImportV2Request {
        PayrollRegisterImportV2Request {
            batch_id: "AG943-2026-10".into(),
            provider_name: "AgPayroll Pro".into(),
            pay_period_start: d(2026, 10, 1),
            pay_period_end: d(2026, 10, 15),
            posting_date: d(2026, 10, 15),
            bank_account: "1100".into(),
            lines: vec![
                PayrollLineV2Input {
                    cost_center: "CC-HARVEST".into(),
                    gross_wages: dec("4000.00"),
                    employer_taxes: dec("306.00"),
                    employee_withholdings: dec("600.00"),
                    net_pay: dec("3400.00"),
                    is_h2a_exempt: false,
                    h2a_exempt_wages: None,
                    enterprise_tag: Some("CORN-2026".into()),
                },
                PayrollLineV2Input {
                    cost_center: "CC-H2A".into(),
                    gross_wages: dec("2500.00"),
                    employer_taxes: dec("0.00"),
                    employee_withholdings: dec("0.00"),
                    net_pay: dec("2500.00"),
                    is_h2a_exempt: true,
                    h2a_exempt_wages: None,
                    enterprise_tag: Some("CORN-2026".into()),
                },
            ],
            tax_remittance_date: None,
            payroll_form: "943".into(),
            is_agricultural_form_943: true,
            sign_off: owner(),
        }
    }

    #[test]
    fn farm_payroll_keeps_imported_bank_fees_separate_from_employer_taxes() {
        use crate::checks::{CheckSplitLine, WriteCheckRequest, write_check};
        use crate::export_zip::build_accountant_zip_bytes;
        use crate::reports::build_schedule_f_report;
        use crate::types::AccountingBasis;
        use std::io::Cursor;

        let (_tmp, ws) = farm_books();
        let expense = |code: &str, name: &str, hint: Option<&str>| {
            create_account(&ws, CreateAccountRequest {
                code: code.into(),
                name: name.into(),
                account_type: AccountType::Expense,
                role: AccountRole::Expense,
                tax_line_hint: hint.map(str::to_owned),
                sign_off: owner(),
            }).unwrap()
        };
        let imported = expense("6290", "Bank Charges", None);
        expense("6291", "Custom fee", Some("Schedule F Line 290"));
        write_check(&ws, WriteCheckRequest {
            check_id: None,
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 3, 5),
            payee_vendor_id: None,
            payee_name: "Pinnacle Bank".into(),
            memo: "Wire fee".into(),
            lines: vec![CheckSplitLine {
                account_code: "6290".into(),
                amount: dec("35.00"),
                memo: "Wire fee".into(),
                dimensions: None,
            }],
            sign_off: owner(),
        }).unwrap();

        let mut paid_payroll = harvest_payroll();
        paid_payroll.tax_remittance_date = Some(d(2026, 10, 20));
        let first = import_payroll_register(&ws, paid_payroll.clone()).unwrap();
        let replay = import_payroll_register(&ws, paid_payroll).unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(replay.payroll_journal_id, first.payroll_journal_id);
        let catalog = load_accounts_catalog(&ws).unwrap();
        assert_eq!(catalog[&imported.code], imported);
        assert_eq!(farm_employer_tax_account(&ws, &catalog, &owner()).unwrap().as_str(), "6292");
        let from = d(2026, 1, 1);
        let to = d(2026, 12, 31);
        for basis in [AccountingBasis::Cash, AccountingBasis::Accrual] {
            let report = build_schedule_f_report(&ws, from, to, basis).unwrap();
            for (line, code, amount) in [("29", "6292", "306.00"), ("32", "6290", "35.00")] {
                let row = report.part_ii_expenses.iter().find(|r| r.line == line).unwrap();
                assert_eq!(row.amount, dec(amount));
                assert_eq!(row.accounts.len(), 1);
                assert_eq!(row.accounts[0].account_code.as_str(), code);
            }
        }

        let package = build_accountant_zip_bytes(&ws, from, to, "ag_farm").unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(package.zip_bytes)).unwrap();
        for name in ["01_profit_and_loss_cash.csv", "02_profit_and_loss_accrual.csv"] {
            let mut csv = csv::Reader::from_reader(archive.by_name(name).unwrap());
            let rows = csv.records().collect::<Result<Vec<_>, _>>().unwrap();
            let fee = rows.iter().find(|row| &row[1] == "6290").unwrap();
            assert_eq!((&fee[2], &fee[3], &fee[4]), ("Bank Charges", "Schedule F Line 32", "-35.00"));
            let tax = rows.iter().find(|row| &row[1] == "6292").unwrap();
            assert_eq!(&tax[2], "Employer Payroll Taxes");
            assert!(tax[3].starts_with(FARM_TAX_LINE));
            assert_eq!(&tax[4], "-306.00");
        }
    }

    #[test]
    fn farm_payroll_uses_an_explicit_tax_mapping_when_the_template_number_is_taken() {
        let (_tmp, ws) = farm_books();
        for (code, name, hint) in [
            ("6290", "Bank Charges", None),
            ("6712", "Employer Contributions", Some("schedule F line 29 (payroll taxes)")),
        ] {
            create_account(&ws, CreateAccountRequest {
                code: code.into(),
                name: name.into(),
                role: AccountRole::Expense,
                account_type: AccountType::Expense,
                tax_line_hint: hint.map(str::to_owned),
                sign_off: owner(),
            }).unwrap();
        }
        import_payroll_register(&ws, harvest_payroll()).unwrap();
        let engine = build_finance_engine(&ws).unwrap();
        let trial = engine.trial_balance(ws.store(), ws.company(), d(2026, 12, 31)).unwrap();
        assert_eq!(trial.account_debit_minus_credit("6712"), dec("306"));
        assert_eq!(trial.account_debit_minus_credit("6290"), Decimal::ZERO);
        assert!(trial.is_balanced);
    }

    #[test]
    fn ag_farm_form_943_payroll_debits_wages_to_6220_and_employer_taxes_to_6290() {
        use crate::reports::build_schedule_f_report;
        use crate::types::AccountingBasis;

        let (_tmp, ws) = farm_books();
        let res = import_payroll_register(&ws, harvest_payroll()).unwrap();

        assert!(res.is_agricultural_form_943);
        assert_eq!(res.total_gross_wages, dec("6500.00"));
        assert_eq!(res.total_employer_taxes, dec("306.00"));

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 10, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("6220"), dec("6500.00"));
        assert_eq!(tb.account_debit_minus_credit("6290"), dec("306.00"));
        assert_eq!(
            -tb.account_debit_minus_credit(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE),
            dec("306.00")
        );
        assert_eq!(
            -tb.account_debit_minus_credit(accounts::WITHHOLDING_TAX_PAYABLE),
            dec("600.00")
        );
        assert_eq!(-tb.account_debit_minus_credit(accounts::TAX_PAYABLE), Decimal::ZERO);

        let sf_accrual = build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Accrual,
        )
        .unwrap();
        let sf_cash = build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Cash,
        )
        .unwrap();
        let line_amt = |sf: &crate::reports::ScheduleFReport, code: &str| {
            sf.part_ii_expenses
                .iter()
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };
        // Accrual recognizes both wages and unpaid employer payroll taxes; Cash defers
        // unpaid employer payroll tax (2230) until remitted in cash.
        assert_eq!(line_amt(&sf_accrual, "22"), dec("6500.00"));
        assert_eq!(line_amt(&sf_accrual, "29"), dec("306.00"));
        assert_eq!(line_amt(&sf_cash, "22"), dec("6500.00"));
        assert_eq!(line_amt(&sf_cash, "29"), Decimal::ZERO);
    }
}

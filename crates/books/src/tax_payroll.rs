use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_compliance::{
    ExemptionCertificate, ExemptionKind, NexusConfig, StateNexus, UsRateTable, UsSalesTaxPack,
};
use bomcad_erp_core::{
    CompliancePack, CostCenter, Currency, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, InvoiceKind, JournalEntry, JournalLine, PartId,
    PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit, accounts,
};
use bomcad_finance::{PayrollBatch, PayrollCostCenterLine};

use crate::accounts::{build_finance_engine, load_accounts_catalog, require_active_account, small_biz_accounts};
use crate::purchasing::company_party_info;
use crate::types::{ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy};
use crate::vault::BooksWorkspace;

/// Request to calculate bounded US destination sales tax for a named jurisdiction & date.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// States where the company has registered sales tax nexus (e.g. `["NE"]`).
    #[serde(default)]
    pub nexus_states: Vec<String>,
    /// Optional registered buyer exemption certificate ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_tax_id: Option<String>,
    /// Optional custom CSV rate table extending the built-in 6-hub table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rate_table_csv: Option<String>,
}

fn default_us() -> String {
    "US".to_string()
}

/// Honest bounded US sales tax quote explicitly distinguishing local rate-table calculation from filing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedTaxQuote {
    pub supported: bool,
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

/// Calculates US destination sales tax via `bomcad-compliance::UsSalesTaxPack` for supported
/// jurisdictions, and reports unsupported states/ZIPs explicitly instead of silently guessing 0%.
pub fn calculate_bounded_us_tax(
    ws: &BooksWorkspace,
    req: BoundedUsTaxRequest,
) -> ErpResult<BoundedTaxQuote> {
    let mut nexus = NexusConfig::new();
    for st in &req.nexus_states {
        let code = st.trim().to_ascii_uppercase();
        if !code.is_empty() {
            nexus.add_nexus(StateNexus {
                state: code.clone(),
                nexus_type: bomcad_compliance::NexusType::Physical,
                registration_id: format!("REG-{code}-DEMO"),
                effective_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
                effective_until: None,
            })?;
        }
    }

    let (rates, rate_source) = match req.custom_rate_table_csv.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(csv_data) => (
            UsRateTable::from_csv_str(csv_data)?,
            "custom_csv_rate_table (local, non-filing)".to_string(),
        ),
        None => (
            UsRateTable::with_default_hubs(),
            "UsSalesTaxPack built-in 6-hub table (NE/TX/CA/IL/MI/NY — local calculation only)".to_string(),
        ),
    };

    let mut pack = UsSalesTaxPack::new(nexus, rates);
    if let Some(ref cert_id) = req.exemption_certificate_id
        && !cert_id.trim().is_empty()
    {
        pack.register_exemption(ExemptionCertificate {
            certificate_id: cert_id.trim().to_string(),
            buyer_tax_id: req.buyer_tax_id.clone().unwrap_or_default(),
            kind: ExemptionKind::Resale,
            states: vec![req.ship_to_state.trim().to_ascii_uppercase()],
            valid_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            valid_until: NaiveDate::from_ymd_opt(2035, 12, 31).unwrap(),
            description: "Registered buyer exemption certificate".to_string(),
        })?;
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
            exemption_certificate: req.exemption_certificate_id.clone(),
        },
        payment_terms: "Net 30".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "transfer".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("ITEM"),
            description: "Taxable merchandise".to_string(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: sub,
            line_total: sub,
            commodity_code: None,
            tax_category: "TAXABLE".to_string(),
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
            let sign = if req.is_credit_note {
                Decimal::from(-1)
            } else {
                Decimal::ONE
            };
            Ok(BoundedTaxQuote {
                supported: true,
                jurisdiction: res.jurisdiction,
                rate_source,
                filing_status: "not_filed (local calculation only; external state filing tracked separately)".to_string(),
                subtotal: inv.subtotal * sign,
                tax_total: inv.tax_total * sign,
                grand_total: inv.grand_total * sign,
                exempt_or_unsupported_reason: res.exempt_reason,
                breakdown: res.breakdown,
            })
        }
        Err(ErpError::NotFound(reason)) => Ok(BoundedTaxQuote {
            supported: false,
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
                "Unsupported jurisdiction in local rate table: {reason}. Import a verified rate CSV or configure an external tax provider."
            )),
            breakdown: vec![],
        }),
        Err(e) => Err(e),
    }
}

/// Request to import an external payroll provider register (e.g. Gusto/ADP) into `bomcad-finance`,
/// optionally posting a separate tax-remittance bank withdrawal and supporting reversal.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Optional separate tax remittance withdrawal date (credits bank, clears `2220` + `2200` payroll taxes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_remittance_date: Option<NaiveDate>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_provider() -> String {
    "External Payroll Provider (Gusto/ADP import)".to_string()
}

fn default_checking_acct() -> String {
    small_biz_accounts::CHECKING.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollImportSummary {
    pub batch_id: String,
    pub provider_name: String,
    pub idempotent_replay: bool,
    pub payroll_journal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_remittance_journal_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_pay: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_remittance: Decimal,
    pub provider_boundary_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReversePayrollRequest {
    pub batch_id: String,
    pub reversal_date: NaiveDate,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Imports an external payroll provider register via canonical `FinanceEngine::import_payroll_batch`.
/// Strictly idempotent by `batch_id` and tracks separate bank remittance entries for bank matching.
pub fn import_payroll_register(
    ws: &BooksWorkspace,
    req: PayrollRegisterImportRequest,
) -> ErpResult<PayrollImportSummary> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payroll.import")?;
    let batch_id = req.batch_id.trim();
    if batch_id.is_empty() {
        return Err(ErpError::Validation("batch_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        aggregate_id: Some(batch_id.to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        let mut prev: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        prev.idempotent_replay = true;
        return Ok(prev);
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, &req.bank_account)?;
    let ccy = ws.currency();

    let batch = PayrollBatch {
        batch_id: batch_id.to_string(),
        company: ws.company().clone(),
        pay_period_start: req.pay_period_start,
        pay_period_end: req.pay_period_end,
        posting_date: req.posting_date,
        currency: ccy,
        net_clearing_account: Some(bank_acct.code.clone()),
        lines: req
            .lines
            .iter()
            .map(|l| PayrollCostCenterLine {
                cost_center: CostCenter::new(l.cost_center.trim()),
                wbs: None,
                gross_wages: round_ccy(l.gross_wages, ccy),
                employer_taxes: round_ccy(l.employer_taxes, ccy),
                employee_withholdings: round_ccy(l.employee_withholdings, ccy),
                net_pay: round_ccy(l.net_pay, ccy),
            })
            .collect(),
    };

    let engine = build_finance_engine(ws)?;
    let imported = engine.import_payroll_batch(ws.store(), &actor, &batch)?;
    let total_tax_remit =
        imported.totals.total_employee_withholdings + imported.totals.total_employer_taxes;

    let mut remit_je_id = None;
    if let Some(remit_date) = req.tax_remittance_date
        && total_tax_remit > Decimal::ZERO
    {
        let mut lines = Vec::new();
        if imported.totals.total_employee_withholdings > Decimal::ZERO {
            lines.push(JournalLine::debit(
                accounts::WITHHOLDING_TAX_PAYABLE,
                imported.totals.total_employee_withholdings,
                ccy,
                format!("Remit employee payroll withholdings ({batch_id})"),
            ));
        }
        if imported.totals.total_employer_taxes > Decimal::ZERO {
            lines.push(JournalLine::debit(
                accounts::TAX_PAYABLE,
                imported.totals.total_employer_taxes,
                ccy,
                format!("Remit employer payroll taxes ({batch_id})"),
            ));
        }
        lines.push(JournalLine::credit(
            bank_acct.code.clone(),
            total_tax_remit,
            ccy,
            format!("Payroll tax remittance bank debit ({batch_id})"),
        ));
        let je = JournalEntry {
            id: format!("PAYROLL-TAX-{batch_id}"),
            company: ws.company().clone(),
            posting_date: remit_date,
            document_date: remit_date,
            period: FiscalPeriod::from_date(remit_date),
            reference: format!("PAYROLL-TAX:{batch_id}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };
        let posted = engine.post_journal(ws.store(), &actor, je)?;
        remit_je_id = Some(posted.entry.id);
    }

    let summary = PayrollImportSummary {
        batch_id: batch_id.to_string(),
        provider_name: req.provider_name,
        idempotent_replay: false,
        payroll_journal_id: imported.journal.entry.id,
        tax_remittance_journal_id: remit_je_id,
        total_gross_wages: imported.totals.total_gross_wages,
        total_employer_taxes: imported.totals.total_employer_taxes,
        total_employee_withholdings: imported.totals.total_employee_withholdings,
        total_net_pay: imported.totals.total_net_pay,
        total_tax_remittance: total_tax_remit,
        provider_boundary_note: "External payroll journal import only — wage calculation, direct deposit transmission, and W-2/941 tax filings remain with the external payroll provider.".to_string(),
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
    ws.store().append(&[ev])?;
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
    let r1 = engine.reverse_journal_for_company(
        ws.store(),
        &actor,
        ws.company(),
        &summary.payroll_journal_id,
        req.reversal_date,
    )?;
    rev_ids.push(r1.entry.id);
    if let Some(ref tax_je) = summary.tax_remittance_journal_id {
        let r2 = engine.reverse_journal_for_company(
            ws.store(),
            &actor,
            ws.company(),
            tax_je,
            req.reversal_date,
        )?;
        rev_ids.push(r2.entry.id);
    }
    Ok(rev_ids)
}

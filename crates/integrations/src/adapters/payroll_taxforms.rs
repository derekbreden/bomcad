//! Live async HTTP payroll adapters (**Gusto**, **ADP**) and **IRS 1099-NEC / 1099-MISC IRIS**
//! CSV & XML exporters.
//!
//! Hard invariants:
//! - Employer payroll taxes ALWAYS route to GL `2230` (`EMPLOYER_PAYROLL_TAX_PAYABLE`) and
//!   **NEVER** touch `2200` (`TAX_PAYABLE` / Sales Tax Payable).
//! - IRS 1099 IRIS exporter strictly enforces the `$600.00` reporting threshold, strictly excludes
//!   credit-card / debit-card / third-party-network (1099-K) payments, excludes exempt corporations
//!   (unless attorney/medical), and validates TINs (`XX-XXXXXXX` EIN or `XXX-XX-XXXX` SSN).

use bomcad_books::{ActionSignOff, PayrollLineV2Input, PayrollRegisterImportV2Request};
use bomcad_erp_core::{Currency, JournalLine, accounts};
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    ensure_success_json, normalize_base_url, parse_json_decimal, require_secret, sha256_hex,
    xml_escape,
};

/// Official Gusto API base URL.
pub const GUSTO_PRODUCTION_BASE_URL: &str = "https://api.gusto.com";
/// Official ADP API base URL.
pub const ADP_PRODUCTION_BASE_URL: &str = "https://api.adp.com";
/// IRS 1099-NEC / 1099-MISC statutory reporting threshold (`$600.00`).
pub const IRS_1099_THRESHOLD_USD: i64 = 600;

/// Normalizes an IRS payroll filing form label (`"941"` or `"943"`).
fn normalize_payroll_form_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper == "943" || upper == "FORM 943" || upper == "FORM_943" || upper.contains("943") {
        Some("943".to_string())
    } else if upper == "941" || upper == "FORM 941" || upper == "FORM_941" || upper.contains("941") {
        Some("941".to_string())
    } else {
        Some(trimmed.to_string())
    }
}

fn is_form_943_label(raw: &str) -> bool {
    normalize_payroll_form_label(raw)
        .as_deref()
        .is_some_and(|s| s == "943")
}

/// Resolves canonical `(payroll_form, is_agricultural_form_943)` across raw provider payload,
/// sync query override, adapter config defaults, and H-2A line flags.
fn resolve_payroll_form_flags(
    raw_form: Option<&str>,
    raw_is_ag: bool,
    query_form: Option<&str>,
    query_is_ag: bool,
    cfg_form: Option<&str>,
    cfg_is_ag: bool,
    lines: &[NormalizedPayrollLine],
) -> (Option<String>, bool) {
    let explicit_form = raw_form
        .and_then(normalize_payroll_form_label)
        .or_else(|| query_form.and_then(normalize_payroll_form_label))
        .or_else(|| cfg_form.and_then(normalize_payroll_form_label));
    let has_h2a = lines
        .iter()
        .any(|l| l.is_h2a_exempt || l.h2a_exempt_wages.is_some_and(|w| w > Decimal::ZERO));
    let is_ag = raw_is_ag
        || query_is_ag
        || cfg_is_ag
        || has_h2a
        || explicit_form.as_deref().is_some_and(is_form_943_label);
    let form = if is_ag {
        Some("943".to_string())
    } else {
        Some(explicit_form.unwrap_or_else(|| "941".to_string()))
    };
    (form, is_ag)
}

/// Query parameters for fetching payroll runs from an external provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayrollSyncQuery {
    pub company_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(default = "default_true")]
    pub processed_only: bool,
    /// Optional IRS payroll filing form override (`"941"` quarterly or `"943"` annual agricultural).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll_form: Option<String>,
    /// Marks synced payroll runs as IRS Form 943 agricultural payroll.
    #[serde(default)]
    pub is_agricultural_form_943: bool,
}

impl Default for PayrollSyncQuery {
    fn default() -> Self {
        Self {
            company_id: String::new(),
            start_date: None,
            end_date: None,
            processed_only: true,
            payroll_form: None,
            is_agricultural_form_943: false,
        }
    }
}

impl PayrollSyncQuery {
    pub fn new(company_id: impl Into<String>) -> Self {
        Self {
            company_id: company_id.into(),
            ..Default::default()
        }
    }

    pub fn with_payroll_form(mut self, form: impl Into<String>) -> Self {
        let f = form.into();
        if is_form_943_label(&f) {
            self.is_agricultural_form_943 = true;
        }
        self.payroll_form = Some(f);
        self
    }

    pub fn with_agricultural_form_943(mut self, enabled: bool) -> Self {
        self.is_agricultural_form_943 = enabled;
        if enabled && self.payroll_form.is_none() {
            self.payroll_form = Some("943".to_string());
        }
        self
    }
}

fn default_true() -> bool {
    true
}

/// Normalized per-employee / per-department payroll line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedPayrollLine {
    pub employee_id: String,
    pub employee_name: String,
    pub cost_center: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_pay: Decimal,
    /// ALWAYS `"2230"` (`EMPLOYER_PAYROLL_TAX_PAYABLE`) — NEVER `"2200"`.
    pub employer_tax_account: String,
    /// ALWAYS `"2220"` (`WITHHOLDING_TAX_PAYABLE`).
    pub withholding_tax_account: String,
    /// True when wages are FICA/FUTA-exempt H-2A agricultural wages (IRC § 3121(b)(1)).
    #[serde(default)]
    pub is_h2a_exempt: bool,
    /// Optional partial FICA-exempt H-2A wage amount within `gross_wages`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub h2a_exempt_wages: Option<Decimal>,
    /// Optional enterprise / crop / farm / job tag forwarded into Books payroll import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
}

/// Normalized payroll run ready for balanced GL posting or `bomcad-books` import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedPayrollRun {
    pub provider: String,
    pub payroll_id: String,
    pub company_id: String,
    pub pay_period_start: NaiveDate,
    pub pay_period_end: NaiveDate,
    pub check_date: NaiveDate,
    pub processed: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_pay: Decimal,
    /// ALWAYS `"2230"` (`EMPLOYER_PAYROLL_TAX_PAYABLE`) — NEVER `"2200"`.
    pub employer_tax_liability_account: String,
    /// ALWAYS `"2220"` (`WITHHOLDING_TAX_PAYABLE`).
    pub employee_withholding_liability_account: String,
    /// Optional IRS payroll filing form (`"941"` quarterly or `"943"` annual agricultural).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll_form: Option<String>,
    /// Explicit Form 943 agricultural payroll flag (propagated cleanly into Books).
    #[serde(default)]
    pub is_agricultural_form_943: bool,
    pub lines: Vec<NormalizedPayrollLine>,
}

impl NormalizedPayrollRun {
    /// Builds balanced double-entry journal lines for this payroll run:
    /// - DR `5300` Payroll Expense (`total_gross_wages + total_employer_taxes`)
    /// - CR `2220` Withholding Tax Payable (`total_employee_withholdings`)
    /// - CR `2230` Employer Payroll Tax Payable (`total_employer_taxes`) — NEVER `2200`!
    /// - CR `bank_account` (`total_net_pay`)
    pub fn to_balanced_journal_lines(
        &self,
        bank_account: &str,
        currency: Currency,
    ) -> AdapterResult<Vec<JournalLine>> {
        if self.employer_tax_liability_account != accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
            || self.employer_tax_liability_account == accounts::TAX_PAYABLE
        {
            return Err(AdapterError::InvalidInput(
                "employer payroll tax liability account must strictly be 2230 (never 2200)"
                    .to_string(),
            ));
        }
        let expected_gross = self.total_employee_withholdings + self.total_net_pay;
        if expected_gross != self.total_gross_wages {
            return Err(AdapterError::InvalidInput(format!(
                "payroll run '{}' out of balance: gross ({}) != withholdings ({}) + net ({})",
                self.payroll_id,
                self.total_gross_wages,
                self.total_employee_withholdings,
                self.total_net_pay
            )));
        }

        let mut lines = Vec::new();
        let total_expense = self.total_gross_wages + self.total_employer_taxes;
        if total_expense > Decimal::ZERO {
            lines.push(JournalLine::debit(
                accounts::PAYROLL_EXPENSE,
                total_expense,
                currency,
                format!("{} payroll {} wages & employer taxes", self.provider, self.payroll_id),
            ));
        }
        if self.total_employee_withholdings > Decimal::ZERO {
            lines.push(JournalLine::credit(
                accounts::WITHHOLDING_TAX_PAYABLE,
                self.total_employee_withholdings,
                currency,
                format!("{} payroll {} employee withholdings", self.provider, self.payroll_id),
            ));
        }
        if self.total_employer_taxes > Decimal::ZERO {
            // Strictly 2230 EMPLOYER_PAYROLL_TAX_PAYABLE — NEVER 2200 Sales Tax Payable!
            lines.push(JournalLine::credit(
                accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
                self.total_employer_taxes,
                currency,
                format!("{} payroll {} employer payroll taxes", self.provider, self.payroll_id),
            ));
        }
        if self.total_net_pay > Decimal::ZERO {
            lines.push(JournalLine::credit(
                bank_account,
                self.total_net_pay,
                currency,
                format!("{} payroll {} net direct deposit", self.provider, self.payroll_id),
            ));
        }
        Ok(lines)
    }

    /// Converts into a [`PayrollRegisterImportV2Request`] ready for `bomcad_books::import_payroll_register_v2`,
    /// preserving agricultural Form 943 flags, filing form selection, and H-2A line metadata.
    pub fn to_books_import_request(
        &self,
        bank_account: &str,
        sign_off: ActionSignOff,
    ) -> PayrollRegisterImportV2Request {
        self.to_books_import_request_with_form(bank_account, None, false, sign_off)
    }

    /// Converts into a [`PayrollRegisterImportV2Request`] with optional caller-level Form 943
    /// override (e.g., when importing into an `ag_farm` tenant).
    pub fn to_books_import_request_with_form(
        &self,
        bank_account: &str,
        payroll_form_override: Option<&str>,
        force_agricultural_form_943: bool,
        sign_off: ActionSignOff,
    ) -> PayrollRegisterImportV2Request {
        let lines: Vec<PayrollLineV2Input> = self
            .lines
            .iter()
            .map(|l| PayrollLineV2Input {
                cost_center: l.cost_center.clone(),
                gross_wages: l.gross_wages,
                employer_taxes: l.employer_taxes,
                employee_withholdings: l.employee_withholdings,
                net_pay: l.net_pay,
                is_h2a_exempt: l.is_h2a_exempt,
                h2a_exempt_wages: l.h2a_exempt_wages,
                enterprise_tag: l.enterprise_tag.clone(),
            })
            .collect();
        let (resolved_form, is_ag) = resolve_payroll_form_flags(
            payroll_form_override,
            force_agricultural_form_943,
            self.payroll_form.as_deref(),
            self.is_agricultural_form_943,
            None,
            false,
            &self.lines,
        );
        PayrollRegisterImportV2Request {
            batch_id: self.payroll_id.clone(),
            provider_name: self.provider.clone(),
            pay_period_start: self.pay_period_start,
            pay_period_end: self.pay_period_end,
            posting_date: self.check_date,
            bank_account: bank_account.to_string(),
            lines,
            tax_remittance_date: None,
            payroll_form: resolved_form.unwrap_or_else(|| {
                if is_ag {
                    "943".to_string()
                } else {
                    "941".to_string()
                }
            }),
            is_agricultural_form_943: is_ag,
            sign_off,
        }
    }

    /// Marks this normalized run as Form 943 agricultural payroll (builder helper).
    pub fn with_agricultural_form_943(mut self, enabled: bool) -> Self {
        self.is_agricultural_form_943 = enabled;
        if enabled {
            self.payroll_form = Some("943".to_string());
        }
        self
    }

    /// Sets an explicit IRS payroll filing form (`"941"` or `"943"`) on this run.
    pub fn with_payroll_form(mut self, form: impl Into<String>) -> Self {
        let normalized = normalize_payroll_form_label(&form.into());
        if normalized.as_deref().is_some_and(is_form_943_label) {
            self.is_agricultural_form_943 = true;
        }
        self.payroll_form = normalized;
        self
    }
}

/// Async trait implemented by external payroll providers (Gusto, ADP).
pub trait PayrollProviderAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn fetch_payrolls<'a>(
        &'a self,
        query: &'a PayrollSyncQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<NormalizedPayrollRun>>>;
}

// ============================================================================
// Gusto Payroll Adapter (`GET /v1/companies/{id}/payrolls`)
// ============================================================================

/// Configuration for [`GustoAdapter`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GustoConfig {
    pub base_url: String,
    pub access_token: String,
    pub timeout_secs: u64,
    /// Optional default IRS payroll form (`"941"` or `"943"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll_form: Option<String>,
    /// Default Form 943 agricultural payroll flag for companies filing IRS Form 943.
    #[serde(default)]
    pub is_agricultural_form_943: bool,
}

impl GustoConfig {
    pub fn new(base_url: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            access_token: access_token.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
            payroll_form: None,
            is_agricultural_form_943: false,
        }
    }

    pub fn with_payroll_form(mut self, form: impl Into<String>) -> Self {
        let f = form.into();
        if is_form_943_label(&f) {
            self.is_agricultural_form_943 = true;
        }
        self.payroll_form = Some(f);
        self
    }

    pub fn with_agricultural_form_943(mut self, enabled: bool) -> Self {
        self.is_agricultural_form_943 = enabled;
        if enabled && self.payroll_form.is_none() {
            self.payroll_form = Some("943".to_string());
        }
        self
    }
}

/// Live async HTTP adapter for Gusto (`GET /v1/companies/{id}/payrolls`).
#[derive(Debug, Clone)]
pub struct GustoAdapter {
    client: reqwest::Client,
    base_url: String,
    access_token: String,
    payroll_form: Option<String>,
    is_agricultural_form_943: bool,
}

impl GustoAdapter {
    pub fn new(config: GustoConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "gusto")?;
        let access_token =
            require_secret(&config.access_token, "gusto", "access_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            access_token,
            payroll_form: config.payroll_form,
            is_agricultural_form_943: config.is_agricultural_form_943,
        })
    }
}

#[derive(Debug, Deserialize)]
struct GustoPayrollRaw {
    payroll_uuid: String,
    check_date: String,
    processed: bool,
    pay_period: GustoPayPeriodRaw,
    totals: GustoTotalsRaw,
    #[serde(default, alias = "tax_form", alias = "filing_form", alias = "form_type")]
    payroll_form: Option<String>,
    #[serde(default, alias = "is_agricultural", alias = "agricultural")]
    is_agricultural_form_943: bool,
    #[serde(default)]
    employee_compensations: Vec<GustoEmployeeCompRaw>,
}

#[derive(Debug, Deserialize)]
struct GustoPayPeriodRaw {
    start_date: String,
    end_date: String,
}

#[derive(Debug, Deserialize)]
struct GustoTotalsRaw {
    gross_pay: Value,
    employer_taxes: Value,
    employee_taxes: Value,
    net_pay: Value,
}

#[derive(Debug, Deserialize)]
struct GustoEmployeeCompRaw {
    employee_uuid: String,
    #[serde(default)]
    employee_name: Option<String>,
    #[serde(default)]
    department: Option<String>,
    gross_pay: Value,
    employer_taxes: Value,
    employee_taxes: Value,
    net_pay: Value,
    #[serde(default, alias = "h2a_exempt")]
    is_h2a_exempt: bool,
    #[serde(default)]
    h2a_exempt_wages: Option<Value>,
    #[serde(default)]
    enterprise_tag: Option<String>,
}

fn parse_ymd(raw: &str, provider: &str, field: &str) -> AdapterResult<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").map_err(|e| AdapterError::InvalidResponse {
        provider: provider.to_string(),
        message: format!("invalid date for '{field}' ('{raw}'): {e}"),
    })
}

impl PayrollProviderAdapter for GustoAdapter {
    fn provider_name(&self) -> &'static str {
        "gusto"
    }

    fn fetch_payrolls<'a>(
        &'a self,
        query: &'a PayrollSyncQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<NormalizedPayrollRun>>> {
        Box::pin(async move {
            let company_id = query.company_id.trim();
            if company_id.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Gusto payroll sync requires non-empty company_id".to_string(),
                ));
            }
            let mut url = format!("{}/v1/companies/{company_id}/payrolls", self.base_url);
            let mut qs = Vec::new();
            if query.processed_only {
                qs.push("processed=true".to_string());
            }
            if let Some(start) = query.start_date {
                qs.push(format!("start_date={}", start.format("%Y-%m-%d")));
            }
            if let Some(end) = query.end_date {
                qs.push(format!("end_date={}", end.format("%Y-%m-%d")));
            }
            if !qs.is_empty() {
                url.push('?');
                url.push_str(&qs.join("&"));
            }

            let resp = self
                .client
                .get(url)
                .bearer_auth(&self.access_token)
                .header("X-Gusto-API-Version", "2025-06-15")
                .send()
                .await?;
            let raw_runs: Vec<GustoPayrollRaw> = ensure_success_json("gusto", resp).await?;
            let mut out = Vec::with_capacity(raw_runs.len());

            for run in raw_runs {
                let start = parse_ymd(&run.pay_period.start_date, "gusto", "pay_period.start_date")?;
                let end = parse_ymd(&run.pay_period.end_date, "gusto", "pay_period.end_date")?;
                let check = parse_ymd(&run.check_date, "gusto", "check_date")?;
                let total_gross = parse_json_decimal(&run.totals.gross_pay, "totals.gross_pay")?;
                let total_emp_tax =
                    parse_json_decimal(&run.totals.employer_taxes, "totals.employer_taxes")?;
                let total_withholding =
                    parse_json_decimal(&run.totals.employee_taxes, "totals.employee_taxes")?;
                let total_net = parse_json_decimal(&run.totals.net_pay, "totals.net_pay")?;

                let mut lines = Vec::new();
                if run.employee_compensations.is_empty() {
                    lines.push(NormalizedPayrollLine {
                        employee_id: "SUMMARY".to_string(),
                        employee_name: "Payroll Run Summary".to_string(),
                        cost_center: "GENERAL".to_string(),
                        gross_wages: total_gross,
                        employer_taxes: total_emp_tax,
                        employee_withholdings: total_withholding,
                        net_pay: total_net,
                        employer_tax_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE.to_string(),
                        withholding_tax_account: accounts::WITHHOLDING_TAX_PAYABLE.to_string(),
                        is_h2a_exempt: false,
                        h2a_exempt_wages: None,
                        enterprise_tag: None,
                    });
                } else {
                    for comp in run.employee_compensations {
                        let h2a_exempt_wages = match comp.h2a_exempt_wages {
                            Some(ref v) if !v.is_null() => {
                                Some(parse_json_decimal(v, "h2a_exempt_wages")?)
                            }
                            _ => None,
                        };
                        lines.push(NormalizedPayrollLine {
                            employee_id: comp.employee_uuid.clone(),
                            employee_name: comp.employee_name.unwrap_or(comp.employee_uuid),
                            cost_center: comp.department.unwrap_or_else(|| "GENERAL".to_string()),
                            gross_wages: parse_json_decimal(&comp.gross_pay, "gross_pay")?,
                            employer_taxes: parse_json_decimal(
                                &comp.employer_taxes,
                                "employer_taxes",
                            )?,
                            employee_withholdings: parse_json_decimal(
                                &comp.employee_taxes,
                                "employee_taxes",
                            )?,
                            net_pay: parse_json_decimal(&comp.net_pay, "net_pay")?,
                            employer_tax_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                                .to_string(),
                            withholding_tax_account: accounts::WITHHOLDING_TAX_PAYABLE.to_string(),
                            is_h2a_exempt: comp.is_h2a_exempt,
                            h2a_exempt_wages,
                            enterprise_tag: comp.enterprise_tag,
                        });
                    }
                }

                let (payroll_form, is_agricultural_form_943) = resolve_payroll_form_flags(
                    run.payroll_form.as_deref(),
                    run.is_agricultural_form_943,
                    query.payroll_form.as_deref(),
                    query.is_agricultural_form_943,
                    self.payroll_form.as_deref(),
                    self.is_agricultural_form_943,
                    &lines,
                );

                out.push(NormalizedPayrollRun {
                    provider: "gusto".to_string(),
                    payroll_id: run.payroll_uuid,
                    company_id: company_id.to_string(),
                    pay_period_start: start,
                    pay_period_end: end,
                    check_date: check,
                    processed: run.processed,
                    total_gross_wages: total_gross,
                    total_employer_taxes: total_emp_tax,
                    total_employee_withholdings: total_withholding,
                    total_net_pay: total_net,
                    employer_tax_liability_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                        .to_string(),
                    employee_withholding_liability_account: accounts::WITHHOLDING_TAX_PAYABLE
                        .to_string(),
                    payroll_form,
                    is_agricultural_form_943,
                    lines,
                });
            }
            Ok(out)
        })
    }
}

// ============================================================================
// ADP Payroll Adapter (`GET /payroll/v1/companies/{id}/payrolls`)
// ============================================================================

/// Configuration for [`AdpAdapter`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdpConfig {
    pub base_url: String,
    pub access_token: String,
    pub timeout_secs: u64,
    /// Optional default IRS payroll form (`"941"` or `"943"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll_form: Option<String>,
    /// Default Form 943 agricultural payroll flag for companies filing IRS Form 943.
    #[serde(default)]
    pub is_agricultural_form_943: bool,
}

impl AdpConfig {
    pub fn new(base_url: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            access_token: access_token.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
            payroll_form: None,
            is_agricultural_form_943: false,
        }
    }

    pub fn with_payroll_form(mut self, form: impl Into<String>) -> Self {
        let f = form.into();
        if is_form_943_label(&f) {
            self.is_agricultural_form_943 = true;
        }
        self.payroll_form = Some(f);
        self
    }

    pub fn with_agricultural_form_943(mut self, enabled: bool) -> Self {
        self.is_agricultural_form_943 = enabled;
        if enabled && self.payroll_form.is_none() {
            self.payroll_form = Some("943".to_string());
        }
        self
    }
}

/// Live async HTTP adapter for ADP (`GET /payroll/v1/companies/{id}/payrolls`).
#[derive(Debug, Clone)]
pub struct AdpAdapter {
    client: reqwest::Client,
    base_url: String,
    access_token: String,
    payroll_form: Option<String>,
    is_agricultural_form_943: bool,
}

impl AdpAdapter {
    pub fn new(config: AdpConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "adp")?;
        let access_token = require_secret(&config.access_token, "adp", "access_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            access_token,
            payroll_form: config.payroll_form,
            is_agricultural_form_943: config.is_agricultural_form_943,
        })
    }
}

#[derive(Debug, Deserialize)]
struct AdpPayrollsApiResponse {
    #[serde(rename = "payrollRuns")]
    payroll_runs: Vec<AdpPayrollRunRaw>,
}

#[derive(Debug, Deserialize)]
struct AdpPayrollRunRaw {
    #[serde(rename = "payrollRunId")]
    payroll_run_id: String,
    #[serde(rename = "payPeriodStartDate")]
    pay_period_start_date: String,
    #[serde(rename = "payPeriodEndDate")]
    pay_period_end_date: String,
    #[serde(rename = "checkDate")]
    check_date: String,
    #[serde(default = "default_true")]
    processed: bool,
    #[serde(rename = "grossPay")]
    gross_pay: Value,
    #[serde(rename = "employerTaxes")]
    employer_taxes: Value,
    #[serde(rename = "employeeWithholdings")]
    employee_withholdings: Value,
    #[serde(rename = "netPay")]
    net_pay: Value,
    #[serde(
        rename = "payrollForm",
        default,
        alias = "payroll_form",
        alias = "taxForm",
        alias = "filingForm"
    )]
    payroll_form: Option<String>,
    #[serde(
        rename = "isAgriculturalForm943",
        default,
        alias = "is_agricultural_form_943",
        alias = "isAgricultural"
    )]
    is_agricultural_form_943: bool,
    #[serde(default)]
    workers: Vec<AdpWorkerLineRaw>,
}

#[derive(Debug, Deserialize)]
struct AdpWorkerLineRaw {
    #[serde(rename = "associateOid")]
    associate_oid: String,
    #[serde(rename = "workerName", default)]
    worker_name: Option<String>,
    #[serde(rename = "costCenter", default)]
    cost_center: Option<String>,
    #[serde(rename = "grossPay")]
    gross_pay: Value,
    #[serde(rename = "employerTaxes")]
    employer_taxes: Value,
    #[serde(rename = "employeeWithholdings")]
    employee_withholdings: Value,
    #[serde(rename = "netPay")]
    net_pay: Value,
    #[serde(rename = "isH2aExempt", default, alias = "is_h2a_exempt")]
    is_h2a_exempt: bool,
    #[serde(rename = "h2aExemptWages", default, alias = "h2a_exempt_wages")]
    h2a_exempt_wages: Option<Value>,
    #[serde(rename = "enterpriseTag", default, alias = "enterprise_tag")]
    enterprise_tag: Option<String>,
}

impl PayrollProviderAdapter for AdpAdapter {
    fn provider_name(&self) -> &'static str {
        "adp"
    }

    fn fetch_payrolls<'a>(
        &'a self,
        query: &'a PayrollSyncQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<NormalizedPayrollRun>>> {
        Box::pin(async move {
            let company_id = query.company_id.trim();
            if company_id.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "ADP payroll sync requires non-empty company_id".to_string(),
                ));
            }
            let url = format!("{}/payroll/v1/companies/{company_id}/payrolls", self.base_url);
            let resp = self
                .client
                .get(url)
                .bearer_auth(&self.access_token)
                .send()
                .await?;
            let parsed: AdpPayrollsApiResponse = ensure_success_json("adp", resp).await?;
            let mut out = Vec::with_capacity(parsed.payroll_runs.len());

            for run in parsed.payroll_runs {
                if query.processed_only && !run.processed {
                    continue;
                }
                let start = parse_ymd(&run.pay_period_start_date, "adp", "payPeriodStartDate")?;
                let end = parse_ymd(&run.pay_period_end_date, "adp", "payPeriodEndDate")?;
                let check = parse_ymd(&run.check_date, "adp", "checkDate")?;
                let total_gross = parse_json_decimal(&run.gross_pay, "grossPay")?;
                let total_emp_tax = parse_json_decimal(&run.employer_taxes, "employerTaxes")?;
                let total_withholding =
                    parse_json_decimal(&run.employee_withholdings, "employeeWithholdings")?;
                let total_net = parse_json_decimal(&run.net_pay, "netPay")?;

                let mut lines = Vec::new();
                if run.workers.is_empty() {
                    lines.push(NormalizedPayrollLine {
                        employee_id: "SUMMARY".to_string(),
                        employee_name: "ADP Payroll Run Summary".to_string(),
                        cost_center: "GENERAL".to_string(),
                        gross_wages: total_gross,
                        employer_taxes: total_emp_tax,
                        employee_withholdings: total_withholding,
                        net_pay: total_net,
                        employer_tax_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE.to_string(),
                        withholding_tax_account: accounts::WITHHOLDING_TAX_PAYABLE.to_string(),
                        is_h2a_exempt: false,
                        h2a_exempt_wages: None,
                        enterprise_tag: None,
                    });
                } else {
                    for w in run.workers {
                        let h2a_exempt_wages = match w.h2a_exempt_wages {
                            Some(ref v) if !v.is_null() => {
                                Some(parse_json_decimal(v, "h2aExemptWages")?)
                            }
                            _ => None,
                        };
                        lines.push(NormalizedPayrollLine {
                            employee_id: w.associate_oid.clone(),
                            employee_name: w.worker_name.unwrap_or(w.associate_oid),
                            cost_center: w.cost_center.unwrap_or_else(|| "GENERAL".to_string()),
                            gross_wages: parse_json_decimal(&w.gross_pay, "grossPay")?,
                            employer_taxes: parse_json_decimal(&w.employer_taxes, "employerTaxes")?,
                            employee_withholdings: parse_json_decimal(
                                &w.employee_withholdings,
                                "employeeWithholdings",
                            )?,
                            net_pay: parse_json_decimal(&w.net_pay, "netPay")?,
                            employer_tax_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                                .to_string(),
                            withholding_tax_account: accounts::WITHHOLDING_TAX_PAYABLE.to_string(),
                            is_h2a_exempt: w.is_h2a_exempt,
                            h2a_exempt_wages,
                            enterprise_tag: w.enterprise_tag,
                        });
                    }
                }

                let (payroll_form, is_agricultural_form_943) = resolve_payroll_form_flags(
                    run.payroll_form.as_deref(),
                    run.is_agricultural_form_943,
                    query.payroll_form.as_deref(),
                    query.is_agricultural_form_943,
                    self.payroll_form.as_deref(),
                    self.is_agricultural_form_943,
                    &lines,
                );

                out.push(NormalizedPayrollRun {
                    provider: "adp".to_string(),
                    payroll_id: run.payroll_run_id,
                    company_id: company_id.to_string(),
                    pay_period_start: start,
                    pay_period_end: end,
                    check_date: check,
                    processed: run.processed,
                    total_gross_wages: total_gross,
                    total_employer_taxes: total_emp_tax,
                    total_employee_withholdings: total_withholding,
                    total_net_pay: total_net,
                    employer_tax_liability_account: accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                        .to_string(),
                    employee_withholding_liability_account: accounts::WITHHOLDING_TAX_PAYABLE
                        .to_string(),
                    payroll_form,
                    is_agricultural_form_943,
                    lines,
                });
            }
            Ok(out)
        })
    }
}

// ============================================================================
// IRS 1099-NEC / 1099-MISC IRIS CSV & XML Exporter
// ============================================================================

/// Validated US Taxpayer Identification Number kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum UsTinKind {
    Ein,
    Ssn,
}

impl UsTinKind {
    pub fn iris_code(self) -> &'static str {
        match self {
            Self::Ein => "EIN",
            Self::Ssn => "SSN",
        }
    }
}

/// Validates a US TIN strictly in `XX-XXXXXXX` (EIN) or `XXX-XX-XXXX` (SSN) format.
pub fn validate_us_tin(raw: &str) -> AdapterResult<UsTinKind> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();

    // EIN: XX-XXXXXXX (10 bytes, hyphen at index 2)
    if bytes.len() == 10
        && bytes[2] == b'-'
        && bytes[..2].iter().all(u8::is_ascii_digit)
        && bytes[3..].iter().all(u8::is_ascii_digit)
    {
        if &trimmed[..2] == "00" || &trimmed[3..] == "0000000" {
            return Err(AdapterError::InvalidInput(format!(
                "invalid EIN '{trimmed}': prefix or serial cannot be all zeros"
            )));
        }
        return Ok(UsTinKind::Ein);
    }

    // SSN: XXX-XX-XXXX (11 bytes, hyphens at indices 3 and 6)
    if bytes.len() == 11
        && bytes[3] == b'-'
        && bytes[6] == b'-'
        && bytes[..3].iter().all(u8::is_ascii_digit)
        && bytes[4..6].iter().all(u8::is_ascii_digit)
        && bytes[7..].iter().all(u8::is_ascii_digit)
    {
        let area = &trimmed[..3];
        let group = &trimmed[4..6];
        let serial = &trimmed[7..];
        if area == "000" || area == "666" || area.starts_with('9') || group == "00" || serial == "0000" {
            return Err(AdapterError::InvalidInput(format!(
                "invalid SSN '{trimmed}': disallowed area/group/serial segment"
            )));
        }
        return Ok(UsTinKind::Ssn);
    }

    Err(AdapterError::InvalidInput(format!(
        "invalid US TIN '{trimmed}': must match XX-XXXXXXX (EIN) or XXX-XX-XXXX (SSN)"
    )))
}

/// IRS 1099 form type supported by the IRIS exporter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Iris1099FormType {
    Form1099Nec,
    Form1099Misc,
}

impl Iris1099FormType {
    pub fn as_iris_label(self) -> &'static str {
        match self {
            Self::Form1099Nec => "1099-NEC",
            Self::Form1099Misc => "1099-MISC",
        }
    }
}

/// Payment settlement rail used to enforce IRS 1099-K exclusion (credit cards / TPSOs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IrisPaymentMethod {
    Check,
    Ach,
    Cash,
    Wire,
    CreditCard,
    DebitCard,
    ThirdPartyNetwork,
}

impl IrisPaymentMethod {
    /// Returns `true` for card/TPSO payments reportable by the processor on Form 1099-K
    /// (MUST be excluded from payer 1099-NEC / 1099-MISC filings per IRS regulations).
    pub fn is_1099k_excluded(self) -> bool {
        matches!(
            self,
            Self::CreditCard | Self::DebitCard | Self::ThirdPartyNetwork
        )
    }
}

/// Payer filing entity details for IRS IRIS transmission.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrisPayerInfo {
    pub legal_name: String,
    pub tin: String,
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub email: String,
}

/// Individual vendor payment record considered for 1099 reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrisRecipientPayment {
    pub payment_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub method: IrisPaymentMethod,
    pub form_type: Iris1099FormType,
    /// `"NEC_BOX_1"` (default for 1099-NEC), `"MISC_BOX_1"` (rents), or `"MISC_BOX_3"` (other).
    #[serde(default = "default_box_code")]
    pub box_code: String,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub federal_tax_withheld: Decimal,
}

fn default_box_code() -> String {
    "NEC_BOX_1".to_string()
}

/// Vendor/contractor record fed into the IRS 1099 IRIS exporter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrisRecipientInput {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin: String,
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    #[serde(default)]
    pub is_exempt_corporation: bool,
    #[serde(default)]
    pub is_attorney_or_medical: bool,
    pub payments: Vec<IrisRecipientPayment>,
}

/// Request to generate an IRS 1099-NEC / 1099-MISC IRIS CSV or XML submission file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrisExportRequest {
    pub tax_year: i32,
    pub payer: IrisPayerInfo,
    pub recipients: Vec<IrisRecipientInput>,
    #[serde(default)]
    pub is_correction: bool,
}

/// Rendered IRS IRIS submission artifact with strict threshold & 1099-K audit totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrisExportResult {
    pub format: String,
    pub content: String,
    pub tax_year: i32,
    pub reportable_count: usize,
    pub excluded_below_threshold_count: usize,
    pub excluded_corporate_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_1099k_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc: Decimal,
    pub sha256_hex: String,
}

struct CompiledIrisRecord {
    form_type: Iris1099FormType,
    vendor_id: String,
    legal_name: String,
    tin: String,
    tin_kind: UsTinKind,
    street: String,
    city: String,
    state: String,
    postal_code: String,
    nec_box1: Decimal,
    misc_box1_rents: Decimal,
    misc_box3_other: Decimal,
    federal_withheld: Decimal,
}

struct CompiledIrisBatch {
    records: Vec<CompiledIrisRecord>,
    excluded_below_threshold_count: usize,
    excluded_corporate_count: usize,
    excluded_1099k_total: Decimal,
    total_1099_nec: Decimal,
    total_1099_misc: Decimal,
}

fn compile_iris_batch(req: &IrisExportRequest) -> AdapterResult<CompiledIrisBatch> {
    if req.tax_year < 2020 || req.tax_year > 2099 {
        return Err(AdapterError::InvalidInput(format!(
            "tax_year {} out of valid range (2020..=2099)",
            req.tax_year
        )));
    }
    if req.payer.legal_name.trim().is_empty() {
        return Err(AdapterError::InvalidInput(
            "IRIS payer legal_name must not be empty".to_string(),
        ));
    }
    validate_us_tin(&req.payer.tin)?;

    let threshold = Decimal::from(IRS_1099_THRESHOLD_USD);
    let mut records = Vec::new();
    let mut excluded_below_threshold_count = 0usize;
    let mut excluded_corporate_count = 0usize;
    let mut excluded_1099k_total = Decimal::ZERO;
    let mut total_1099_nec = Decimal::ZERO;
    let mut total_1099_misc = Decimal::ZERO;

    for recipient in &req.recipients {
        let mut nec_box1 = Decimal::ZERO;
        let mut nec_fed_wh = Decimal::ZERO;
        let mut misc_box1 = Decimal::ZERO;
        let mut misc_box3 = Decimal::ZERO;
        let mut misc_fed_wh = Decimal::ZERO;

        for pmt in &recipient.payments {
            if pmt.date.year() != req.tax_year {
                continue;
            }
            if pmt.amount <= Decimal::ZERO {
                continue;
            }
            if pmt.method.is_1099k_excluded() {
                excluded_1099k_total += pmt.amount;
                continue;
            }
            match pmt.form_type {
                Iris1099FormType::Form1099Nec => {
                    nec_box1 += pmt.amount;
                    nec_fed_wh += pmt.federal_tax_withheld;
                }
                Iris1099FormType::Form1099Misc => {
                    if pmt.box_code.eq_ignore_ascii_case("MISC_BOX_3") {
                        misc_box3 += pmt.amount;
                    } else {
                        misc_box1 += pmt.amount;
                    }
                    misc_fed_wh += pmt.federal_tax_withheld;
                }
            }
        }

        if recipient.is_exempt_corporation && !recipient.is_attorney_or_medical {
            if nec_box1 > Decimal::ZERO || (misc_box1 + misc_box3) > Decimal::ZERO {
                excluded_corporate_count += 1;
            }
            continue;
        }

        if nec_box1 > Decimal::ZERO {
            if nec_box1 >= threshold {
                let tin_kind = validate_us_tin(&recipient.tin)?;
                total_1099_nec += nec_box1;
                records.push(CompiledIrisRecord {
                    form_type: Iris1099FormType::Form1099Nec,
                    vendor_id: recipient.vendor_id.clone(),
                    legal_name: recipient.legal_name.clone(),
                    tin: recipient.tin.trim().to_string(),
                    tin_kind,
                    street: recipient.street.clone(),
                    city: recipient.city.clone(),
                    state: recipient.state.trim().to_ascii_uppercase(),
                    postal_code: recipient.postal_code.clone(),
                    nec_box1: nec_box1.round_dp(2),
                    misc_box1_rents: Decimal::ZERO,
                    misc_box3_other: Decimal::ZERO,
                    federal_withheld: nec_fed_wh.round_dp(2),
                });
            } else {
                excluded_below_threshold_count += 1;
            }
        }

        let misc_total = misc_box1 + misc_box3;
        if misc_total > Decimal::ZERO {
            if misc_total >= threshold {
                let tin_kind = validate_us_tin(&recipient.tin)?;
                total_1099_misc += misc_total;
                records.push(CompiledIrisRecord {
                    form_type: Iris1099FormType::Form1099Misc,
                    vendor_id: recipient.vendor_id.clone(),
                    legal_name: recipient.legal_name.clone(),
                    tin: recipient.tin.trim().to_string(),
                    tin_kind,
                    street: recipient.street.clone(),
                    city: recipient.city.clone(),
                    state: recipient.state.trim().to_ascii_uppercase(),
                    postal_code: recipient.postal_code.clone(),
                    nec_box1: Decimal::ZERO,
                    misc_box1_rents: misc_box1.round_dp(2),
                    misc_box3_other: misc_box3.round_dp(2),
                    federal_withheld: misc_fed_wh.round_dp(2),
                });
            } else {
                excluded_below_threshold_count += 1;
            }
        }
    }

    Ok(CompiledIrisBatch {
        records,
        excluded_below_threshold_count,
        excluded_corporate_count,
        excluded_1099k_total: excluded_1099k_total.round_dp(2),
        total_1099_nec: total_1099_nec.round_dp(2),
        total_1099_misc: total_1099_misc.round_dp(2),
    })
}

/// Exports reportable IRS 1099-NEC & 1099-MISC records in **IRS IRIS Bulk CSV** intake format.
pub fn export_iris_1099_csv(req: &IrisExportRequest) -> AdapterResult<IrisExportResult> {
    let batch = compile_iris_batch(req)?;
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "TaxYear",
        "FormType",
        "CorrectionIndicator",
        "PayerTIN",
        "PayerName",
        "PayerAddress",
        "PayerCity",
        "PayerState",
        "PayerZIP",
        "RecipientTIN",
        "RecipientTINType",
        "RecipientName",
        "RecipientAddress",
        "RecipientCity",
        "RecipientState",
        "RecipientZIP",
        "AccountNumber",
        "Box1_NonemployeeComp",
        "Box1_Rents",
        "Box3_OtherIncome",
        "FederalTaxWithheld",
    ])
    .map_err(|e| AdapterError::Serialization(format!("failed writing IRIS CSV header: {e}")))?;

    let corr = if req.is_correction { "Y" } else { "N" };
    for rec in &batch.records {
        wtr.write_record([
            &req.tax_year.to_string(),
            rec.form_type.as_iris_label(),
            corr,
            req.payer.tin.trim(),
            req.payer.legal_name.trim(),
            req.payer.street.trim(),
            req.payer.city.trim(),
            &req.payer.state.trim().to_ascii_uppercase(),
            req.payer.postal_code.trim(),
            &rec.tin,
            rec.tin_kind.iris_code(),
            rec.legal_name.trim(),
            rec.street.trim(),
            rec.city.trim(),
            &rec.state,
            rec.postal_code.trim(),
            rec.vendor_id.trim(),
            &format!("{:.2}", rec.nec_box1),
            &format!("{:.2}", rec.misc_box1_rents),
            &format!("{:.2}", rec.misc_box3_other),
            &format!("{:.2}", rec.federal_withheld),
        ])
        .map_err(|e| AdapterError::Serialization(format!("failed writing IRIS CSV row: {e}")))?;
    }

    let bytes = wtr
        .into_inner()
        .map_err(|e| AdapterError::Serialization(format!("failed flushing IRIS CSV: {e}")))?;
    let content = String::from_utf8(bytes)
        .map_err(|e| AdapterError::Serialization(format!("invalid UTF-8 in IRIS CSV: {e}")))?;
    let digest = sha256_hex(content.as_bytes());

    Ok(IrisExportResult {
        format: "csv".to_string(),
        content,
        tax_year: req.tax_year,
        reportable_count: batch.records.len(),
        excluded_below_threshold_count: batch.excluded_below_threshold_count,
        excluded_corporate_count: batch.excluded_corporate_count,
        excluded_1099k_total: batch.excluded_1099k_total,
        total_1099_nec: batch.total_1099_nec,
        total_1099_misc: batch.total_1099_misc,
        sha256_hex: digest,
    })
}

/// Exports reportable IRS 1099-NEC & 1099-MISC records in **IRS IRIS XML** intake format.
pub fn export_iris_1099_xml(req: &IrisExportRequest) -> AdapterResult<IrisExportResult> {
    let batch = compile_iris_batch(req)?;
    let corr_bool = if req.is_correction { "true" } else { "false" };

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<IRSubmission xmlns=\"urn:us:gov:treasury:irs:ir\" version=\"1.0\">\n");
    xml.push_str(&format!("  <TaxYr>{}</TaxYr>\n", req.tax_year));
    xml.push_str(&format!("  <CorrectedInd>{corr_bool}</CorrectedInd>\n"));
    xml.push_str("  <PayerGrp>\n");
    xml.push_str(&format!(
        "    <PayerTIN>{}</PayerTIN>\n",
        xml_escape(req.payer.tin.trim())
    ));
    xml.push_str(&format!(
        "    <PayerName>{}</PayerName>\n",
        xml_escape(req.payer.legal_name.trim())
    ));
    xml.push_str("    <USAddress>\n");
    xml.push_str(&format!(
        "      <AddressLine1Txt>{}</AddressLine1Txt>\n",
        xml_escape(req.payer.street.trim())
    ));
    xml.push_str(&format!(
        "      <CityNm>{}</CityNm>\n",
        xml_escape(req.payer.city.trim())
    ));
    xml.push_str(&format!(
        "      <StateAbbreviationCd>{}</StateAbbreviationCd>\n",
        xml_escape(&req.payer.state.trim().to_ascii_uppercase())
    ));
    xml.push_str(&format!(
        "      <ZIPCd>{}</ZIPCd>\n",
        xml_escape(req.payer.postal_code.trim())
    ));
    xml.push_str("    </USAddress>\n");
    xml.push_str("  </PayerGrp>\n");
    xml.push_str("  <FormDetails>\n");

    for rec in &batch.records {
        let tag = match rec.form_type {
            Iris1099FormType::Form1099Nec => "Form1099NECDetail",
            Iris1099FormType::Form1099Misc => "Form1099MISCDetail",
        };
        xml.push_str(&format!("    <{tag}>\n"));
        xml.push_str(&format!("      <TaxYr>{}</TaxYr>\n", req.tax_year));
        xml.push_str(&format!(
            "      <RecipientTIN>{}</RecipientTIN>\n",
            xml_escape(&rec.tin)
        ));
        xml.push_str(&format!(
            "      <TINTypeCd>{}</TINTypeCd>\n",
            rec.tin_kind.iris_code()
        ));
        xml.push_str(&format!(
            "      <RecipientName>{}</RecipientName>\n",
            xml_escape(rec.legal_name.trim())
        ));
        xml.push_str(&format!(
            "      <AccountNum>{}</AccountNum>\n",
            xml_escape(rec.vendor_id.trim())
        ));
        xml.push_str("      <USAddress>\n");
        xml.push_str(&format!(
            "        <AddressLine1Txt>{}</AddressLine1Txt>\n",
            xml_escape(rec.street.trim())
        ));
        xml.push_str(&format!(
            "        <CityNm>{}</CityNm>\n",
            xml_escape(rec.city.trim())
        ));
        xml.push_str(&format!(
            "        <StateAbbreviationCd>{}</StateAbbreviationCd>\n",
            xml_escape(&rec.state)
        ));
        xml.push_str(&format!(
            "        <ZIPCd>{}</ZIPCd>\n",
            xml_escape(rec.postal_code.trim())
        ));
        xml.push_str("      </USAddress>\n");
        match rec.form_type {
            Iris1099FormType::Form1099Nec => {
                xml.push_str(&format!(
                    "      <NonemployeeCompAmt>{:.2}</NonemployeeCompAmt>\n",
                    rec.nec_box1
                ));
            }
            Iris1099FormType::Form1099Misc => {
                xml.push_str(&format!(
                    "      <RentAmt>{:.2}</RentAmt>\n",
                    rec.misc_box1_rents
                ));
                xml.push_str(&format!(
                    "      <OtherIncomeAmt>{:.2}</OtherIncomeAmt>\n",
                    rec.misc_box3_other
                ));
            }
        }
        xml.push_str(&format!(
            "      <FederalIncomeTaxWithheldAmt>{:.2}</FederalIncomeTaxWithheldAmt>\n",
            rec.federal_withheld
        ));
        xml.push_str(&format!("    </{tag}>\n"));
    }

    xml.push_str("  </FormDetails>\n");
    xml.push_str("  <SubmissionSummaryGrp>\n");
    xml.push_str(&format!(
        "    <TotalFormCnt>{}</TotalFormCnt>\n",
        batch.records.len()
    ));
    xml.push_str(&format!(
        "    <Total1099NECAmt>{:.2}</Total1099NECAmt>\n",
        batch.total_1099_nec
    ));
    xml.push_str(&format!(
        "    <Total1099MISCAmt>{:.2}</Total1099MISCAmt>\n",
        batch.total_1099_misc
    ));
    xml.push_str("  </SubmissionSummaryGrp>\n");
    xml.push_str("</IRSubmission>\n");

    let digest = sha256_hex(xml.as_bytes());
    Ok(IrisExportResult {
        format: "xml".to_string(),
        content: xml,
        tax_year: req.tax_year,
        reportable_count: batch.records.len(),
        excluded_below_threshold_count: batch.excluded_below_threshold_count,
        excluded_corporate_count: batch.excluded_corporate_count,
        excluded_1099k_total: batch.excluded_1099k_total,
        total_1099_nec: batch.total_1099_nec,
        total_1099_misc: batch.total_1099_misc,
        sha256_hex: digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    #[tokio::test]
    async fn gusto_and_adp_route_employer_payroll_taxes_strictly_to_2230_never_2200() {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/v1/companies/co_gusto_01/payrolls"))
            .and(header("authorization", "Bearer gusto_tok"))
            .and(query_param("processed", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "payroll_uuid": "pr_gusto_20260615",
                    "check_date": "2026-06-15",
                    "processed": true,
                    "pay_period": {
                        "start_date": "2026-06-01",
                        "end_date": "2026-06-14"
                    },
                    "totals": {
                        "gross_pay": "5000.00",
                        "employer_taxes": "382.50",
                        "employee_taxes": "1100.00",
                        "net_pay": "3900.00"
                    },
                    "employee_compensations": [
                        {
                            "employee_uuid": "emp_1",
                            "employee_name": "Alex Machinist",
                            "department": "CNC-SHOP",
                            "gross_pay": "5000.00",
                            "employer_taxes": "382.50",
                            "employee_taxes": "1100.00",
                            "net_pay": "3900.00"
                        }
                    ]
                }
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/payroll/v1/companies/co_adp_01/payrolls"))
            .and(header("authorization", "Bearer adp_tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "payrollRuns": [
                    {
                        "payrollRunId": "adp_run_99",
                        "payPeriodStartDate": "2026-06-01",
                        "payPeriodEndDate": "2026-06-14",
                        "checkDate": "2026-06-15",
                        "processed": true,
                        "grossPay": "4000.00",
                        "employerTaxes": "306.00",
                        "employeeWithholdings": "800.00",
                        "netPay": "3200.00",
                        "workers": []
                    }
                ]
            })))
            .mount(&server)
            .await;

        let gusto =
            GustoAdapter::new(GustoConfig::new(server.uri(), "gusto_tok")).expect("gusto");
        let g_runs = gusto
            .fetch_payrolls(&PayrollSyncQuery {
                company_id: "co_gusto_01".to_string(),
                start_date: None,
                end_date: None,
                processed_only: true,
                payroll_form: None,
                is_agricultural_form_943: false,
            })
            .await
            .expect("gusto runs");
        assert_eq!(g_runs.len(), 1);
        assert_eq!(g_runs[0].employer_tax_liability_account, "2230");
        assert_ne!(g_runs[0].employer_tax_liability_account, "2200");
        assert_eq!(g_runs[0].payroll_form.as_deref(), Some("941"));
        assert!(!g_runs[0].is_agricultural_form_943);

        let je_lines = g_runs[0]
            .to_balanced_journal_lines("1100", Currency::USD)
            .expect("balanced payroll JE");
        assert!(je_lines.iter().any(|l| l.account.as_str() == "2230" && l.credit == dec("382.50")));
        assert!(je_lines.iter().any(|l| l.account.as_str() == "2220" && l.credit == dec("1100.00")));
        assert!(
            !je_lines.iter().any(|l| l.account.as_str() == "2200"),
            "employer payroll taxes MUST NEVER route to 2200 Sales Tax Payable!"
        );
        let debits: Decimal = je_lines.iter().map(|l| l.debit).sum();
        let credits: Decimal = je_lines.iter().map(|l| l.credit).sum();
        assert_eq!(debits, credits);
        assert_eq!(debits, dec("5382.50"));

        let adp = AdpAdapter::new(AdpConfig::new(server.uri(), "adp_tok")).expect("adp");
        let a_runs = adp
            .fetch_payrolls(&PayrollSyncQuery {
                company_id: "co_adp_01".to_string(),
                start_date: None,
                end_date: None,
                processed_only: true,
                payroll_form: None,
                is_agricultural_form_943: false,
            })
            .await
            .expect("adp runs");
        assert_eq!(a_runs[0].employer_tax_liability_account, "2230");
        assert_eq!(a_runs[0].payroll_form.as_deref(), Some("941"));
        assert!(!a_runs[0].is_agricultural_form_943);
        let a_je = a_runs[0]
            .to_balanced_journal_lines("1100", Currency::USD)
            .expect("adp JE");
        assert!(a_je.iter().any(|l| l.account.as_str() == "2230" && l.credit == dec("306.00")));
        assert!(!a_je.iter().any(|l| l.account.as_str() == "2200"));
    }

    #[tokio::test]
    async fn gusto_and_adp_propagate_agricultural_form_943_and_h2a_into_books_request() {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/v1/companies/co_farm_01/payrolls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "payroll_uuid": "pr_gusto_harvest_2026",
                    "check_date": "2026-10-31",
                    "processed": true,
                    "payroll_form": "943",
                    "is_agricultural_form_943": true,
                    "pay_period": {
                        "start_date": "2026-10-16",
                        "end_date": "2026-10-31"
                    },
                    "totals": {
                        "gross_pay": "4200.00",
                        "employer_taxes": "153.00",
                        "employee_taxes": "420.00",
                        "net_pay": "3780.00"
                    },
                    "employee_compensations": [
                        {
                            "employee_uuid": "emp_h2a_1",
                            "employee_name": "Mateo Harvest",
                            "department": "HARVEST-CORN",
                            "gross_pay": "2200.00",
                            "employer_taxes": "0.00",
                            "employee_taxes": "120.00",
                            "net_pay": "2080.00",
                            "is_h2a_exempt": true,
                            "h2a_exempt_wages": "2200.00",
                            "enterprise_tag": "corn-2026"
                        },
                        {
                            "employee_uuid": "emp_local_2",
                            "employee_name": "Caleb Combine",
                            "department": "HARVEST-CORN",
                            "gross_pay": "2000.00",
                            "employer_taxes": "153.00",
                            "employee_taxes": "300.00",
                            "net_pay": "1700.00",
                            "enterprise_tag": "corn-2026"
                        }
                    ]
                }
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/payroll/v1/companies/co_farm_adp/payrolls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "payrollRuns": [
                    {
                        "payrollRunId": "adp_farm_oct",
                        "payPeriodStartDate": "2026-10-01",
                        "payPeriodEndDate": "2026-10-15",
                        "checkDate": "2026-10-16",
                        "processed": true,
                        "grossPay": "3000.00",
                        "employerTaxes": "229.50",
                        "employeeWithholdings": "450.00",
                        "netPay": "2550.00",
                        "workers": []
                    }
                ]
            })))
            .mount(&server)
            .await;

        let gusto =
            GustoAdapter::new(GustoConfig::new(server.uri(), "gusto_farm_tok")).expect("gusto");
        let g_runs = gusto
            .fetch_payrolls(&PayrollSyncQuery::new("co_farm_01"))
            .await
            .expect("gusto farm runs");
        assert_eq!(g_runs.len(), 1);
        assert!(g_runs[0].is_agricultural_form_943);
        assert_eq!(g_runs[0].payroll_form.as_deref(), Some("943"));
        let books_req = g_runs[0]
            .to_books_import_request("1100", ActionSignOff::owner_confirmed("ruthie"));
        assert!(books_req.is_agricultural_form_943);
        assert_eq!(books_req.payroll_form, "943");
        assert_eq!(books_req.lines.len(), 2);
        assert!(books_req.lines[0].is_h2a_exempt);
        assert_eq!(books_req.lines[0].h2a_exempt_wages, Some(dec("2200.00")));
        assert_eq!(books_req.lines[0].enterprise_tag.as_deref(), Some("corn-2026"));

        // ADP run marked as Form 943 via query flag flows cleanly into Books import request.
        let adp = AdpAdapter::new(
            AdpConfig::new(server.uri(), "adp_farm_tok").with_agricultural_form_943(true),
        )
        .expect("adp");
        let a_runs = adp
            .fetch_payrolls(&PayrollSyncQuery::new("co_farm_adp").with_payroll_form("943"))
            .await
            .expect("adp farm runs");
        assert!(a_runs[0].is_agricultural_form_943);
        assert_eq!(a_runs[0].payroll_form.as_deref(), Some("943"));
        let adp_books_req = a_runs[0]
            .to_books_import_request("1100", ActionSignOff::owner_confirmed("ruthie"));
        assert!(adp_books_req.is_agricultural_form_943);
        assert_eq!(adp_books_req.payroll_form, "943");
    }

    #[test]
    fn iris_1099_csv_and_xml_enforce_600_threshold_exclude_1099k_and_validate_tins() {
        assert_eq!(validate_us_tin("47-1234567").unwrap(), UsTinKind::Ein);
        assert_eq!(validate_us_tin("123-45-6789").unwrap(), UsTinKind::Ssn);
        assert!(validate_us_tin("00-1234567").is_err());
        assert!(validate_us_tin("666-12-3456").is_err());
        assert!(validate_us_tin("123456789").is_err());

        let req = IrisExportRequest {
            tax_year: 2026,
            payer: IrisPayerInfo {
                legal_name: "Voss Farms & Cattle LLC".to_string(),
                tin: "47-1234567".to_string(),
                street: "1200 County Rd 14".to_string(),
                city: "Wahoo".to_string(),
                state: "NE".to_string(),
                postal_code: "68066".to_string(),
                phone: "402-555-0100".to_string(),
                email: "ap@vossfarms.example".to_string(),
            },
            recipients: vec![
                // Reportable 1099-NEC ($900 ACH + $2,500 Credit Card -> ONLY $900 reportable!)
                IrisRecipientInput {
                    vendor_id: "V-MECH-01".to_string(),
                    legal_name: "Prairie Diesel Repair".to_string(),
                    tin: "123-45-6789".to_string(),
                    street: "45 Main St".to_string(),
                    city: "Wahoo".to_string(),
                    state: "NE".to_string(),
                    postal_code: "68066".to_string(),
                    is_exempt_corporation: false,
                    is_attorney_or_medical: false,
                    payments: vec![
                        IrisRecipientPayment {
                            payment_id: "P1".to_string(),
                            date: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
                            amount: dec("900.00"),
                            method: IrisPaymentMethod::Ach,
                            form_type: Iris1099FormType::Form1099Nec,
                            box_code: "NEC_BOX_1".to_string(),
                            federal_tax_withheld: Decimal::ZERO,
                        },
                        IrisRecipientPayment {
                            payment_id: "P2".to_string(),
                            date: NaiveDate::from_ymd_opt(2026, 5, 12).unwrap(),
                            amount: dec("2500.00"),
                            method: IrisPaymentMethod::CreditCard,
                            form_type: Iris1099FormType::Form1099Nec,
                            box_code: "NEC_BOX_1".to_string(),
                            federal_tax_withheld: Decimal::ZERO,
                        },
                    ],
                },
                // Below $600 threshold after excluding 1099-K card payment ($450 check + $800 card -> excluded!)
                IrisRecipientInput {
                    vendor_id: "V-SMALL-02".to_string(),
                    legal_name: "Small Contractor".to_string(),
                    tin: "98-7654321".to_string(),
                    street: "8 Oak Rd".to_string(),
                    city: "Omaha".to_string(),
                    state: "NE".to_string(),
                    postal_code: "68102".to_string(),
                    is_exempt_corporation: false,
                    is_attorney_or_medical: false,
                    payments: vec![
                        IrisRecipientPayment {
                            payment_id: "P3".to_string(),
                            date: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
                            amount: dec("450.00"),
                            method: IrisPaymentMethod::Check,
                            form_type: Iris1099FormType::Form1099Nec,
                            box_code: "NEC_BOX_1".to_string(),
                            federal_tax_withheld: Decimal::ZERO,
                        },
                        IrisRecipientPayment {
                            payment_id: "P4".to_string(),
                            date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
                            amount: dec("800.00"),
                            method: IrisPaymentMethod::ThirdPartyNetwork,
                            form_type: Iris1099FormType::Form1099Nec,
                            box_code: "NEC_BOX_1".to_string(),
                            federal_tax_withheld: Decimal::ZERO,
                        },
                    ],
                },
                // Reportable 1099-MISC Box 1 Land Rent ($12,000 check)
                IrisRecipientInput {
                    vendor_id: "V-LAND-03".to_string(),
                    legal_name: "Saunders Land Trust".to_string(),
                    tin: "47-7654321".to_string(),
                    street: "900 Elm Ave".to_string(),
                    city: "Wahoo".to_string(),
                    state: "NE".to_string(),
                    postal_code: "68066".to_string(),
                    is_exempt_corporation: false,
                    is_attorney_or_medical: false,
                    payments: vec![IrisRecipientPayment {
                        payment_id: "P5".to_string(),
                        date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                        amount: dec("12000.00"),
                        method: IrisPaymentMethod::Check,
                        form_type: Iris1099FormType::Form1099Misc,
                        box_code: "MISC_BOX_1".to_string(),
                        federal_tax_withheld: Decimal::ZERO,
                    }],
                },
            ],
            is_correction: false,
        };

        let csv_out = export_iris_1099_csv(&req).expect("export iris csv");
        assert_eq!(csv_out.reportable_count, 2);
        assert_eq!(csv_out.excluded_below_threshold_count, 1);
        assert_eq!(csv_out.excluded_1099k_total, dec("3300.00"));
        assert_eq!(csv_out.total_1099_nec, dec("900.00"));
        assert_eq!(csv_out.total_1099_misc, dec("12000.00"));
        assert!(csv_out.content.contains("1099-NEC"));
        assert!(csv_out.content.contains("1099-MISC"));
        assert!(csv_out.content.contains("900.00"));
        assert!(!csv_out.content.contains("Small Contractor"));

        let xml_out = export_iris_1099_xml(&req).expect("export iris xml");
        assert!(xml_out.content.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml_out.content.contains("<Form1099NECDetail>"));
        assert!(xml_out.content.contains("<NonemployeeCompAmt>900.00</NonemployeeCompAmt>"));
        assert!(xml_out.content.contains("<Form1099MISCDetail>"));
        assert!(xml_out.content.contains("<RentAmt>12000.00</RentAmt>"));
        assert!(xml_out.content.contains("Voss Farms &amp; Cattle LLC"));
        assert!(!xml_out.content.contains("Small Contractor"));

        // Invalid TIN on a reportable vendor fails closed
        let mut bad_tin_req = req;
        bad_tin_req.recipients[0].tin = "BAD-TIN".to_string();
        assert!(export_iris_1099_csv(&bad_tin_req).is_err());
    }
}

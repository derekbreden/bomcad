use std::path::PathBuf;

use base64::Engine as _;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use bomcad_erp_core::{ErpError, ErpResult};

use crate::accounts::{
    CreateAccountV2Request, create_account, list_accounts, record_opening_balances,
    record_transfer, rename_account, set_account_active,
};
use crate::assets_loans::{
    amortization_schedule, compute_1099_summary, dispose_fixed_asset, fixed_asset_schedule,
    list_fixed_assets, list_loans, list_vendor_tax_profiles, post_depreciation_run,
    record_loan_draw, record_loan_payment, record_vendor_1099_payment, register_fixed_asset,
    register_loan, upsert_vendor_tax_profile,
};
use crate::banking::{
    ImportStatementOptionsRequest, complete_reconciliation, create_and_match_from_statement,
    create_split_and_match_from_statement, import_statement_with_options, list_payee_rules,
    list_statement_lines, list_undeposited_receipts, match_statement_line, match_undeposited_batch,
    reconciliation_status, reopen_reconciliation, suggest_statement_categorizations,
    unmatch_statement_line, upsert_payee_rule,
};
use crate::builds_sales::{
    CreateEstimateV2Request, CreateInvoiceV2Request, RecordBuildV2Request,
    RecordCustomerCreditV2Request, RecordCustomerPaymentV2Request, create_customer_invoice,
    create_estimate, create_payment_link, list_builds, list_customer_invoices, list_estimates,
    list_shipments, list_stock, record_build, record_customer_credit, record_customer_payment,
    record_processor_payout, ship_goods,
};
use crate::checks::{list_checks, next_check_number, void_check, write_check};
use crate::crm_service::{
    DEFAULT_CREW_HOURLY_RATE, DEFAULT_SERVICE_MILEAGE_RATE, job_profitability_report,
    job_profitability_report_with_rates, list_recurring_routes, list_route_visits,
    list_service_customers, record_route_visit, run_batch_invoicing, upsert_recurring_route,
    upsert_service_customer,
};
use crate::export_zip::{build_accountant_zip_bytes, import_cpa_adjusting_entries_csv};
use crate::pdf::render_domestic_invoice_pdf;
use crate::purchasing::{
    CreatePoV2Request, ReceivePoV2Request, RecordBillV2Request, create_purchase_order,
    list_goods_receipts, list_purchase_orders, list_vendor_bills, pay_vendor_bill,
    receive_purchase_order, record_vendor_bill, record_vendor_credit,
};
use crate::receipts::{approve_receipt, ingest_receipt, list_receipts};
use crate::reports::{
    close_month, dimension_profit_and_loss, evaluate_future_quote, export_accountant_package,
    financial_statements, list_future_quotes, owner_dashboard, post_manual_journal, reopen_month,
    reverse_journal,
};
use crate::tax_payroll::{
    BoundedUsTaxV2Request, PayrollRegisterImportV2Request, calculate_bounded_us_tax_v2,
    fuel_tax_credit_summary, get_tax_profile, import_payroll_register_v2, record_fuel_purchase,
    reverse_payroll_register, upsert_tax_profile,
};
use crate::types::{AccountingBasis, ActionSignOff};
use crate::vault::{BooksWorkspace, CreateCompanyRequest};

/// Unified JSON command dispatcher for native Mac FFI (`crates/ffi/src/books.rs`) and HTTP routes.
///
/// Every request (except `books.vault.restore`) expects `"vault_path": "/abs/path/to/private/vault"`.
/// All mutating ops require `"sign_off": { "confirmed": true, ... }` (or top-level `"confirmed": true`).
pub fn dispatch_json(op: &str, mut params: Value) -> ErpResult<Value> {
    normalize_top_level_sign_off(&mut params);

    match op.trim() {
        "books.vault.create" => {
            let vault_path = req_path(&params, "vault_path")?;
            let req: CreateCompanyRequest = parse_req(&params)?;
            let ws = BooksWorkspace::create_blank(&vault_path, req)?;
            to_val(ws.summary()?)
        }
        "books.vault.summary" => {
            let ws = open_ws(&params)?;
            to_val(ws.summary()?)
        }
        "books.vault.export" => {
            let ws = open_ws(&params)?;
            let dest = req_path(&params, "dest_path")?;
            to_val(ws.export_vault_backup(&dest)?)
        }
        "books.vault.restore" => {
            let archive = req_path(&params, "archive_path")?;
            let dest = req_path(&params, "dest_path")?;
            let (_ws, report) = BooksWorkspace::restore_vault_backup(&archive, &dest)?;
            to_val(report)
        }
        "books.dashboard" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or_else(today_utc);
            to_val(owner_dashboard(&ws, as_of)?)
        }
        "books.accounts.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_accounts(&ws, as_of)?)
        }
        "books.accounts.create" => {
            post(&params, |ws, r: CreateAccountV2Request| create_account(ws, r))
        }
        "books.accounts.rename" => post(&params, rename_account),
        "books.accounts.deactivate" => post(&params, set_account_active),
        "books.opening.record" => post(&params, record_opening_balances),
        "books.transfer.record" => post(&params, record_transfer),
        "books.journal.post" => post(&params, post_manual_journal),
        "books.journal.reverse" => post(&params, reverse_journal),
        "books.po.create" => {
            post(&params, |ws, r: CreatePoV2Request| create_purchase_order(ws, r))
        }
        "books.po.list" => {
            let ws = open_ws(&params)?;
            to_val(list_purchase_orders(&ws)?)
        }
        "books.po.receive" => {
            post(&params, |ws, r: ReceivePoV2Request| receive_purchase_order(ws, r))
        }
        "books.receipts_po.list" => {
            let ws = open_ws(&params)?;
            to_val(list_goods_receipts(&ws)?)
        }
        "books.bills.record" => {
            post(&params, |ws, r: RecordBillV2Request| record_vendor_bill(ws, r))
        }
        "books.bills.pay" => post(&params, pay_vendor_bill),
        "books.bills.credit" => post(&params, record_vendor_credit),
        "books.bills.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_vendor_bills(&ws, as_of)?)
        }
        "books.builds.record" => {
            post(&params, |ws, r: RecordBuildV2Request| record_build(ws, r))
        }
        "books.builds.list" => {
            let ws = open_ws(&params)?;
            to_val(list_builds(&ws)?)
        }
        "books.stock.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_stock(&ws, as_of)?)
        }
        "books.estimates.create" => {
            post(&params, |ws, r: CreateEstimateV2Request| create_estimate(ws, r))
        }
        "books.estimates.list" => {
            let ws = open_ws(&params)?;
            to_val(list_estimates(&ws)?)
        }
        "books.shipments.record" => post(&params, ship_goods),
        "books.shipments.list" => {
            let ws = open_ws(&params)?;
            to_val(list_shipments(&ws)?)
        }
        "books.invoices.create" => {
            post(&params, |ws, r: CreateInvoiceV2Request| create_customer_invoice(ws, r))
        }
        "books.invoices.credit" => {
            post(&params, |ws, r: RecordCustomerCreditV2Request| record_customer_credit(ws, r))
        }
        "books.invoices.pdf" => {
            let ws = open_ws(&params)?;
            let inv_id = req_str(&params, "invoice_id")?;
            let bytes = match opt_date(&params, "as_of")? {
                Some(day) => crate::pdf::render_invoice_as_of(&ws, &inv_id, day)?,
                None => render_domestic_invoice_pdf(&ws, &inv_id)?,
            };
            Ok(json!({
                "invoice_id": inv_id,
                "filename": format!("invoice-{inv_id}.pdf"),
                "mime_type": "application/pdf",
                "size_bytes": bytes.len(),
                "pdf_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            }))
        }
        "books.invoices.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_customer_invoices(&ws, as_of)?)
        }
        "books.payments.link" => post(&params, create_payment_link),
        "books.payments.collect" => {
            post(&params, |ws, r: RecordCustomerPaymentV2Request| record_customer_payment(ws, r))
        }
        "books.payments.payout" => post(&params, record_processor_payout),
        "books.statements.import" => {
            post::<ImportStatementOptionsRequest, _>(&params, import_statement_with_options)
        }
        "books.statements.list" => {
            let ws = open_ws(&params)?;
            let acct = req_str(&params, "account_code")?;
            to_val(list_statement_lines(&ws, &acct)?)
        }
        "books.statements.match" => post(&params, match_statement_line),
        "books.statements.unmatch" => post(&params, unmatch_statement_line),
        "books.statements.create_and_match" => post(&params, create_and_match_from_statement),
        "books.statements.split_and_match" => post(&params, create_split_and_match_from_statement),
        "books.statements.undeposited_list" => {
            let ws = open_ws(&params)?;
            let acct = opt_str(&params, "undeposited_account");
            to_val(list_undeposited_receipts(&ws, acct.as_deref())?)
        }
        "books.statements.undeposited_batch" => post(&params, match_undeposited_batch),
        "books.statements.rules.upsert" => post(&params, upsert_payee_rule),
        "books.statements.rules.list" => {
            let ws = open_ws(&params)?;
            to_val(list_payee_rules(&ws)?)
        }
        "books.statements.suggest" => {
            let ws = open_ws(&params)?;
            let acct = req_str(&params, "account_code")?;
            to_val(suggest_statement_categorizations(&ws, &acct)?)
        }
        "books.reconcile.status" => {
            let ws = open_ws(&params)?;
            to_val(reconciliation_status(&ws, parse_req(&params)?)?)
        }
        "books.reconcile.complete" => post(&params, complete_reconciliation),
        "books.reconcile.reopen" => post(&params, reopen_reconciliation),
        "books.checks.write" => post(&params, write_check),
        "books.checks.void" => post(&params, void_check),
        "books.checks.list" => {
            let ws = open_ws(&params)?;
            to_val(list_checks(&ws)?)
        }
        "books.checks.next_number" => {
            let ws = open_ws(&params)?;
            let acct = opt_str(&params, "bank_account_code")
                .or_else(|| opt_str(&params, "account_code"))
                .unwrap_or_else(|| "1100".to_string());
            let next = next_check_number(&ws, &acct)?;
            Ok(json!({
                "bank_account_code": acct,
                "next_check_number": next,
            }))
        }
        "books.service.customers.upsert" => post(&params, upsert_service_customer),
        "books.service.customers.list" => {
            let ws = open_ws(&params)?;
            to_val(list_service_customers(&ws)?)
        }
        "books.service.routes.upsert" => post(&params, upsert_recurring_route),
        "books.service.routes.list" => {
            let ws = open_ws(&params)?;
            to_val(list_recurring_routes(&ws)?)
        }
        "books.service.visits.record" => post(&params, record_route_visit),
        "books.service.visits.list" => {
            let ws = open_ws(&params)?;
            to_val(list_route_visits(&ws)?)
        }
        "books.service.batch_invoice" => post(&params, run_batch_invoicing),
        "books.service.profitability" => {
            let ws = open_ws(&params)?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            let crew_rate = opt_decimal(&params, "crew_hourly_rate")?;
            let mile_rate = opt_decimal(&params, "mileage_rate")?;
            let report = match (crew_rate, mile_rate) {
                (Some(cr), Some(mr)) => {
                    job_profitability_report_with_rates(&ws, from, to, cr, mr)?
                }
                (Some(cr), None) => job_profitability_report_with_rates(
                    &ws,
                    from,
                    to,
                    cr,
                    DEFAULT_SERVICE_MILEAGE_RATE
                        .parse::<Decimal>()
                        .unwrap_or_default(),
                )?,
                (None, Some(mr)) => job_profitability_report_with_rates(
                    &ws,
                    from,
                    to,
                    DEFAULT_CREW_HOURLY_RATE
                        .parse::<Decimal>()
                        .unwrap_or_default(),
                    mr,
                )?,
                (None, None) => job_profitability_report(&ws, from, to)?,
            };
            to_val(report)
        }
        "books.receipts.ingest" => post(&params, ingest_receipt),
        "books.receipts.approve" => post(&params, approve_receipt),
        "books.receipts.list" => {
            let ws = open_ws(&params)?;
            to_val(list_receipts(&ws)?)
        }
        "books.attachments.read" => {
            let ws = open_ws(&params)?;
            let att_id = req_str(&params, "attachment_id")?;
            let (meta, bytes) = ws.read_attachment(&att_id)?;
            Ok(json!({
                "meta": meta,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            }))
        }
        "books.tax.profile.upsert" => post(&params, upsert_tax_profile),
        "books.tax.profile.get" => {
            let ws = open_ws(&params)?;
            to_val(get_tax_profile(&ws)?)
        }
        "books.tax.quote" => {
            let ws = open_ws(&params)?;
            to_val(calculate_bounded_us_tax_v2(
                &ws,
                parse_req::<BoundedUsTaxV2Request>(&params)?,
            )?)
        }
        "books.payroll.import" => {
            post::<PayrollRegisterImportV2Request, _>(&params, import_payroll_register_v2)
        }
        "books.payroll.reverse" => post(&params, reverse_payroll_register),
        "books.fuel.record" => post(&params, record_fuel_purchase),
        "books.fuel.summary" => {
            let ws = open_ws(&params)?;
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(fuel_tax_credit_summary(&ws, year)?)
        }
        "books.assets.register" => post(&params, register_fixed_asset),
        "books.assets.list" => {
            let ws = open_ws(&params)?;
            to_val(list_fixed_assets(&ws)?)
        }
        "books.assets.depreciate" => post(&params, post_depreciation_run),
        "books.assets.dispose" => post(&params, dispose_fixed_asset),
        "books.assets.schedule" => {
            let ws = open_ws(&params)?;
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(fixed_asset_schedule(&ws, year)?)
        }
        "books.loans.register" => post(&params, register_loan),
        "books.loans.list" => {
            let ws = open_ws(&params)?;
            to_val(list_loans(&ws)?)
        }
        "books.loans.draw" => post(&params, record_loan_draw),
        "books.loans.payment" => post(&params, record_loan_payment),
        "books.loans.amortization" => {
            let ws = open_ws(&params)?;
            let loan_id = req_str(&params, "loan_id")?;
            let loans = list_loans(&ws)?;
            let loan = loans
                .iter()
                .find(|l| l.loan_id == loan_id)
                .ok_or_else(|| ErpError::NotFound(format!("loan '{loan_id}' not found")))?;
            let schedule = amortization_schedule(loan)?;
            Ok(json!({
                "loan": loan,
                "schedule": schedule,
            }))
        }
        "books.vendors.tax_profile.upsert" => post(&params, upsert_vendor_tax_profile),
        "books.vendors.tax_profile.list" => {
            let ws = open_ws(&params)?;
            to_val(list_vendor_tax_profiles(&ws)?)
        }
        "books.1099.payment.record" => post(&params, record_vendor_1099_payment),
        "books.1099.summary" => {
            let ws = open_ws(&params)?;
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(compute_1099_summary(&ws, year)?)
        }
        "books.reports.statements" => {
            let ws = open_ws(&params)?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            let basis = match params
                .get("basis")
                .and_then(Value::as_str)
                .unwrap_or("accrual")
                .to_ascii_lowercase()
                .as_str()
            {
                "cash" => AccountingBasis::Cash,
                _ => AccountingBasis::Accrual,
            };
            to_val(financial_statements(&ws, from, to, basis)?)
        }
        "books.reports.dimension_pnl" => {
            let ws = open_ws(&params)?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            let basis = match params
                .get("basis")
                .and_then(Value::as_str)
                .unwrap_or("accrual")
                .to_ascii_lowercase()
                .as_str()
            {
                "cash" => AccountingBasis::Cash,
                _ => AccountingBasis::Accrual,
            };
            let dim_key = params
                .get("dimension_key")
                .or_else(|| params.get("dimension_type"))
                .or_else(|| params.get("dimension"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ErpError::Validation(
                        "missing required string field 'dimension_key'".to_string(),
                    )
                })?;
            to_val(dimension_profit_and_loss(&ws, from, to, basis, dim_key)?)
        }
        "books.quote.compare" => post(&params, evaluate_future_quote),
        "books.quote.list" => {
            let ws = open_ws(&params)?;
            to_val(list_future_quotes(&ws)?)
        }
        "books.period.close" => post(&params, close_month),
        "books.period.reopen" => post(&params, reopen_month),
        "books.export.accountant" => {
            let ws = open_ws(&params)?;
            let dest = req_path(&params, "dest_dir")?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            to_val(export_accountant_package(&ws, &dest, from, to)?)
        }
        "books.export.accountant_zip" => {
            let ws = open_ws(&params)?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
            let profile = opt_str(&params, "profile").unwrap_or_else(|| "general".to_string());
            let artifact = build_accountant_zip_bytes(&ws, from, to, &profile)?;
            Ok(json!({
                "filename": artifact.filename,
                "sha256": artifact.sha256,
                "size_bytes": artifact.size_bytes,
                "files": artifact.files,
                "mime_type": "application/zip",
                "zip_base64": base64::engine::general_purpose::STANDARD.encode(&artifact.zip_bytes),
            }))
        }
        "books.export.import_cpa_adjustments" => {
            let csv_text = params
                .get("csv_text")
                .or_else(|| params.get("csv"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ErpError::Validation("missing required string field 'csv_text'".to_string())
                })?
                .to_string();
            let sign_off: ActionSignOff = match params.get("sign_off") {
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| ErpError::Validation(format!("invalid sign_off: {e}")))?,
                None => ActionSignOff::default(),
            };
            open_ws(&params)?.transact(|ws| {
                to_val(import_cpa_adjusting_entries_csv(ws, &csv_text, sign_off)?)
            })
        }
        other => Err(ErpError::NotFound(format!("unknown Books operation '{other}'"))),
    }
}

fn today_utc() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

fn post<T: DeserializeOwned, R: serde::Serialize>(
    params: &Value,
    command: fn(&BooksWorkspace, T) -> ErpResult<R>,
) -> ErpResult<Value> {
    let request = parse_req(params)?;
    open_ws(params)?.transact(|ws| to_val(command(ws, request)?))
}

fn open_ws(params: &Value) -> ErpResult<BooksWorkspace> {
    let path = req_path(params, "vault_path")?;
    BooksWorkspace::open(&path)
}

fn req_str(params: &Value, key: &str) -> ErpResult<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| ErpError::Validation(format!("missing required string field '{key}'")))
}

fn opt_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn opt_i32(params: &Value, key: &str) -> ErpResult<Option<i32>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .map(Some)
            .ok_or_else(|| ErpError::Validation(format!("invalid integer for '{key}'"))),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i32>()
                    .map(Some)
                    .map_err(|_| ErpError::Validation(format!("invalid integer '{trimmed}' for '{key}'")))
            }
        }
        Some(_) => Err(ErpError::Validation(format!("invalid integer for '{key}'"))),
    }
}

fn opt_decimal(params: &Value, key: &str) -> ErpResult<Option<Decimal>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<Decimal>()
                    .map(Some)
                    .map_err(|_| ErpError::Validation(format!("invalid decimal '{trimmed}' for '{key}'")))
            }
        }
        Some(Value::Number(n)) => n
            .to_string()
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ErpError::Validation(format!("invalid decimal for '{key}'"))),
        Some(_) => Err(ErpError::Validation(format!("invalid decimal for '{key}'"))),
    }
}

fn req_path(params: &Value, key: &str) -> ErpResult<PathBuf> {
    Ok(PathBuf::from(req_str(params, key)?))
}

fn opt_date(params: &Value, key: &str) -> ErpResult<Option<NaiveDate>> {
    match params.get(key).and_then(Value::as_str).map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| ErpError::Validation(format!("invalid date '{s}' for '{key}'; expected YYYY-MM-DD"))),
    }
}

fn parse_req<T: DeserializeOwned>(params: &Value) -> ErpResult<T> {
    serde_json::from_value(params.clone())
        .map_err(|e| ErpError::Validation(format!("invalid Books request payload: {e}")))
}

fn to_val<T: serde::Serialize>(v: T) -> ErpResult<Value> {
    serde_json::to_value(v).map_err(Into::into)
}

/// Convenience: allows callers to pass top-level `confirmed: true` / `actor_id` / `role`
/// in addition to nested `sign_off: { confirmed: true, ... }`.
fn normalize_top_level_sign_off(params: &mut Value) {
    let Some(obj) = params.as_object_mut() else {
        return;
    };
    if obj.contains_key("sign_off") {
        return;
    }
    if obj.contains_key("confirmed") || obj.contains_key("actor_id") || obj.contains_key("role") {
        let confirmed = obj
            .get("confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let actor_id = obj.get("actor_id").cloned().unwrap_or(Value::Null);
        let display_name = obj.get("display_name").cloned().unwrap_or(Value::Null);
        let role = obj.get("role").cloned().unwrap_or(Value::Null);
        obj.insert(
            "sign_off".to_string(),
            json!({
                "confirmed": confirmed,
                "actor_id": actor_id,
                "display_name": display_name,
                "role": role,
            }),
        );
    }
}

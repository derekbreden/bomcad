use std::path::PathBuf;

use base64::Engine as _;
use chrono::NaiveDate;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use bomcad_erp_core::{ErpError, ErpResult};

use crate::accounts::{
    create_account, list_accounts, record_opening_balances, record_transfer, rename_account,
    set_account_active,
};
use crate::banking::{
    complete_reconciliation, create_and_match_from_statement, import_statement,
    list_statement_lines, match_statement_line, reconciliation_status, reopen_reconciliation,
};
use crate::builds_sales::{
    create_customer_invoice, create_estimate, create_payment_link, list_builds,
    list_customer_invoices, list_estimates, list_shipments, list_stock, record_build,
    record_customer_credit, record_customer_payment, record_processor_payout, ship_goods,
};
use crate::pdf::render_domestic_invoice_pdf;
use crate::purchasing::{
    create_purchase_order, list_goods_receipts, list_purchase_orders, list_vendor_bills,
    pay_vendor_bill, receive_purchase_order, record_vendor_bill, record_vendor_credit,
};
use crate::receipts::{approve_receipt, ingest_receipt, list_receipts};
use crate::reports::{
    close_month, evaluate_future_quote, export_accountant_package, financial_statements,
    list_future_quotes, owner_dashboard,
};
use crate::tax_payroll::{
    calculate_bounded_us_tax, import_payroll_register, reverse_payroll_register,
};
use crate::types::AccountingBasis;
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
        "books.accounts.create" => post(&params, create_account),
        "books.accounts.rename" => post(&params, rename_account),
        "books.accounts.deactivate" => post(&params, set_account_active),
        "books.opening.record" => post(&params, record_opening_balances),
        "books.transfer.record" => post(&params, record_transfer),
        "books.po.create" => post(&params, create_purchase_order),
        "books.po.list" => {
            let ws = open_ws(&params)?;
            to_val(list_purchase_orders(&ws)?)
        }
        "books.po.receive" => post(&params, receive_purchase_order),
        "books.receipts_po.list" => {
            let ws = open_ws(&params)?;
            to_val(list_goods_receipts(&ws)?)
        }
        "books.bills.record" => post(&params, record_vendor_bill),
        "books.bills.pay" => post(&params, pay_vendor_bill),
        "books.bills.credit" => post(&params, record_vendor_credit),
        "books.bills.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_vendor_bills(&ws, as_of)?)
        }
        "books.builds.record" => post(&params, record_build),
        "books.builds.list" => {
            let ws = open_ws(&params)?;
            to_val(list_builds(&ws)?)
        }
        "books.stock.list" => {
            let ws = open_ws(&params)?;
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_stock(&ws, as_of)?)
        }
        "books.estimates.create" => post(&params, create_estimate),
        "books.estimates.list" => {
            let ws = open_ws(&params)?;
            to_val(list_estimates(&ws)?)
        }
        "books.shipments.record" => post(&params, ship_goods),
        "books.shipments.list" => {
            let ws = open_ws(&params)?;
            to_val(list_shipments(&ws)?)
        }
        "books.invoices.create" => post(&params, create_customer_invoice),
        "books.invoices.credit" => post(&params, record_customer_credit),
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
        "books.payments.collect" => post(&params, record_customer_payment),
        "books.payments.payout" => post(&params, record_processor_payout),
        "books.statements.import" => post(&params, import_statement),
        "books.statements.list" => {
            let ws = open_ws(&params)?;
            let acct = req_str(&params, "account_code")?;
            to_val(list_statement_lines(&ws, &acct)?)
        }
        "books.statements.match" => post(&params, match_statement_line),
        "books.statements.create_and_match" => post(&params, create_and_match_from_statement),
        "books.reconcile.status" => {
            let ws = open_ws(&params)?;
            to_val(reconciliation_status(&ws, parse_req(&params)?)?)
        }
        "books.reconcile.complete" => post(&params, complete_reconciliation),
        "books.reconcile.reopen" => post(&params, reopen_reconciliation),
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
        "books.tax.quote" => {
            let ws = open_ws(&params)?;
            to_val(calculate_bounded_us_tax(&ws, parse_req(&params)?)?)
        }
        "books.payroll.import" => post(&params, import_payroll_register),
        "books.payroll.reverse" => post(&params, reverse_payroll_register),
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
        "books.quote.compare" => post(&params, evaluate_future_quote),
        "books.quote.list" => {
            let ws = open_ws(&params)?;
            to_val(list_future_quotes(&ws)?)
        }
        "books.period.close" => post(&params, close_month),
        "books.export.accountant" => {
            let ws = open_ws(&params)?;
            let dest = req_path(&params, "dest_dir")?;
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            to_val(export_accountant_package(&ws, &dest, from, to)?)
        }
        other => Err(ErpError::NotFound(format!("unknown Books operation '{other}'"))),
    }
}

use chrono::Datelike;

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

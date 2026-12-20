//! Authenticated tenant-isolated Books command bridge (`books.*`).

use std::path::Path;
use std::sync::Arc;

use bomcad_erp_core::Permission;
use bomcad_master::BusinessProfile;
use bomcad_platform_db::TenantDb;
use chrono::Datelike;
use serde_json::{Value, json};

use crate::checks::{ChecksBatchRequest, checks_batch};
use crate::dispatch::{dispatch_json, is_read_only_books_op};
use crate::reports::{build_schedule_f_report, financial_statements, owner_dashboard};

use super::{
    FinanceCaller, FinanceError, FinanceOutcome, FinanceResult, bound_sign_off_for_payload,
    enforce_export_financials, enforce_read, enforce_read_financials, enforce_write,
    enforce_write_any, map_books_err, open_books_workspace, parse_basis, parse_optional_date,
    resolve_company_code, resolve_date_range, today_utc,
};

/// Executes any tenant-scoped `books.*` command against the company's books in the tenant's
/// workspace, enforcing per-operation RBAC.
pub fn execute_books_op(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    op: &str,
    mut params: Value,
) -> FinanceResult<FinanceOutcome> {
    let op_trimmed = op.trim();
    if !op_trimmed.starts_with("books.") {
        return Err(FinanceError::NotFound(format!(
            "unknown Books operation '{op_trimmed}'"
        )));
    }
    let is_extra_read_op = matches!(
        op_trimmed,
        "books.reports.schedule_f"
            | "books.receipts_po.list"
            | "books.overview"
            | "books.checks.batch"
            | "books.checks.pdf_batch"
    );
    let is_sensitive_export_op = matches!(
        op_trimmed,
        "books.1099.summary"
            | "books.1099.iris_export"
            | "books.payroll.list"
            | "books.payroll.filing_summary"
            | "books.export.accountant_zip"
    );
    let is_counter_till_read_op = matches!(
        op_trimmed,
        "books.stock.list"
            | "books.invoices.list"
            | "books.invoices.pdf"
            | "books.deposits.list"
            | "books.service.prepaid.list"
            | "books.service.customers.list"
            | "books.service.routes.list"
            | "books.service.visits.list"
            | "books.service.jobs.list"
            | "books.service.chemical_log"
            | "books.tax.quote"
            | "books.company.branding"
            | "books.company.branding.get"
            | "books.periods.list_closed"
            | "books.period.list_closed"
    );
    let is_read = is_read_only_books_op(op_trimmed) || is_extra_read_op;
    let is_financial_read_op = is_read && !is_counter_till_read_op;
    let is_counter_receipt_return = matches!(
        op_trimmed,
        "books.invoices.credit" | "books.invoice.credit"
    ) && params
        .get("source_receipt_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let write_perms: Option<&[Permission]> = if is_sensitive_export_op || is_read {
        None
    } else if matches!(
        op_trimmed,
        "books.period.close"
            | "books.period.reopen"
            | "books.periods.lock_year"
            | "books.period.lock_year"
    ) {
        Some(&[Permission::ClosePeriod])
    } else if is_counter_receipt_return {
        Some(&[
            Permission::CollectPayment,
            Permission::PostJournal,
            Permission::ManageFinanceMaster,
            Permission::Admin,
        ])
    } else if matches!(
        op_trimmed,
        "books.invoices.credit" | "books.invoice.credit" | "books.invoices.apply_credit"
    ) {
        Some(&[
            Permission::PostJournal,
            Permission::ManageFinanceMaster,
            Permission::Admin,
        ])
    } else if matches!(
        op_trimmed,
        "books.counter.sale" | "books.payments.collect"
    ) {
        Some(&[Permission::CollectPayment, Permission::PostJournal])
    } else if matches!(
        op_trimmed,
        "books.invoices.create"
            | "books.invoice.create"
            | "books.invoices.send"
            | "books.invoice.send"
            | "books.payments.link"
            | "books.service.batch_invoice"
    ) {
        Some(&[Permission::PostInvoice, Permission::PostJournal])
    } else if matches!(
        op_trimmed,
        "books.service.customers.upsert"
            | "books.service.routes.upsert"
            | "books.service.visits.schedule"
            | "books.service.visits.cancel_return"
            | "books.service.visits.revise"
            | "books.service.visits.move"
    ) {
        Some(&[
            Permission::WriteSales,
            Permission::PostInvoice,
            Permission::PostJournal,
        ])
    } else if matches!(
        op_trimmed,
        "books.accounts.create"
            | "books.accounts.rename"
            | "books.accounts.update"
            | "books.accounts.deactivate"
            | "books.company.branding.set"
            | "books.company.branding.update"
            | "books.tax.profile.upsert"
            | "books.assets.register"
            | "books.loans.register"
            | "books.vendors.tax_profile.upsert"
            | "books.statements.rules.upsert"
            | "books.ag.enterprise_acres.set"
            | "books.ag.crop_share.lease.upsert"
            | "books.ag.grain.contract.upsert"
    ) {
        Some(&[Permission::ManageFinanceMaster, Permission::PostJournal])
    } else {
        Some(&[Permission::PostJournal])
    };

    if is_sensitive_export_op {
        if caller.is_agent || !caller.actor.has_permission(Permission::ExportFinancials) {
            return Err(FinanceError::Forbidden(
                "Sensitive financial exports require human ExportFinancials permission".into(),
            ));
        }
    } else if is_financial_read_op {
        if !caller.actor.has_permission(Permission::ReadFinancials) {
            return Err(FinanceError::Forbidden(format!(
                "Financial operation '{op_trimmed}' requires ReadFinancials permission"
            )));
        }
    } else if is_read {
        if !caller.actor.has_permission(Permission::ReadAll) {
            return Err(FinanceError::Forbidden(
                "Read access requires ReadAll permission".into(),
            ));
        }
    } else if let Some(perms) = write_perms
        && (caller.is_agent || !perms.iter().any(|p| caller.actor.has_permission(*p)))
    {
        return Err(FinanceError::Forbidden(format!(
            "Operation '{op_trimmed}' requires authorized human permissions"
        )));
    }

    if !params.is_object() {
        return Err(FinanceError::Validation(
            "request body must be a JSON object".into(),
        ));
    }

    let requested_co = params
        .get("company")
        .or_else(|| params.get("company_code"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let company = resolve_company_code(db, caller.actor, requested_co.as_deref())?;

    if is_sensitive_export_op {
        enforce_export_financials(caller, &company)?;
    } else if is_financial_read_op {
        enforce_read_financials(caller, &company)?;
    } else if is_read {
        enforce_read(caller, &company)?;
    } else if let Some(perms) = write_perms {
        if perms.len() == 1 {
            enforce_write(caller, &company, None, perms[0])?;
        } else {
            enforce_write_any(caller, &company, None, perms)?;
        }
    }

    let ws = open_books_workspace(db, tenant_dir, &company)?;

    if op_trimmed == "books.receipts_po.list" {
        let receipts =
            crate::purchasing::list_goods_received(&ws, caller.actor).map_err(map_books_err)?;
        return Ok(FinanceOutcome::read(json!(receipts)));
    }

    let param_tax_year = params
        .get("tax_year")
        .or_else(|| params.get("year"))
        .and_then(|v| {
            v.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i32>().ok()))
        });

    if op_trimmed == "books.reports.schedule_f" {
        let basis_raw = params.get("basis").and_then(Value::as_str).or(Some("cash"));
        let basis = parse_basis(basis_raw)?;
        let (from, to) = resolve_date_range(
            params.get("from").and_then(Value::as_str),
            params.get("to").and_then(Value::as_str),
            param_tax_year,
        )?;
        let report = build_schedule_f_report(&ws, from, to, basis).map_err(map_books_err)?;
        let data = serde_json::to_value(report).map_err(|e| FinanceError::Validation(e.to_string()))?;
        return Ok(FinanceOutcome::read(data));
    }

    if op_trimmed == "books.overview" {
        let default_basis = if ws.business_profile() == Some(BusinessProfile::AgFarm) {
            "cash"
        } else {
            "accrual"
        };
        let basis = parse_basis(
            params
                .get("basis")
                .and_then(Value::as_str)
                .or(Some(default_basis)),
        )?;
        let (from, to) = resolve_date_range(
            params.get("from").and_then(Value::as_str),
            params.get("to").and_then(Value::as_str),
            param_tax_year,
        )?;
        let as_of = parse_optional_date(params.get("as_of").and_then(Value::as_str), "as_of")?
            .unwrap_or(to);
        let dash = owner_dashboard(&ws, as_of).map_err(map_books_err)?;
        let stmts = financial_statements(&ws, from, to, basis).map_err(map_books_err)?;
        let mut out = serde_json::to_value(&dash).unwrap_or_else(|_| json!({}));
        if let Some(obj) = out.as_object_mut() {
            obj.insert("tax_year".to_string(), json!(to.year()));
            obj.insert("from".to_string(), json!(from.to_string()));
            obj.insert("to".to_string(), json!(to.to_string()));
            obj.insert("basis".to_string(), json!(basis));
            obj.insert(
                "statements".to_string(),
                serde_json::to_value(&stmts).unwrap_or(Value::Null),
            );
            if let Some(ref sf) = stmts.schedule_f {
                obj.insert(
                    "schedule_f".to_string(),
                    serde_json::to_value(sf).unwrap_or(Value::Null),
                );
            }
        }
        return Ok(FinanceOutcome::read(out));
    }

    if matches!(op_trimmed, "books.checks.batch" | "books.checks.pdf_batch") {
        let mut req: ChecksBatchRequest = serde_json::from_value(params)
            .map_err(|e| FinanceError::Validation(format!("invalid batch check request: {e}")))?;
        if op_trimmed == "books.checks.pdf_batch" {
            req.include_pdf = true;
        }
        let resp = checks_batch(&ws, req).map_err(map_books_err)?;
        let data = serde_json::to_value(resp).map_err(|e| FinanceError::Validation(e.to_string()))?;
        return Ok(FinanceOutcome::read(data));
    }

    if let Some(obj) = params.as_object_mut() {
        if let Some(yr) = param_tax_year {
            let (from, to) = resolve_date_range(
                obj.get("from").and_then(Value::as_str),
                obj.get("to").and_then(Value::as_str),
                Some(yr),
            )?;
            if matches!(
                op_trimmed,
                "books.reports.statements"
                    | "books.reports.dimension_pnl"
                    | "books.export.accountant_zip"
            ) {
                obj.entry("from".to_string())
                    .or_insert_with(|| Value::String(from.to_string()));
                obj.entry("to".to_string())
                    .or_insert_with(|| Value::String(to.to_string()));
            }
            if op_trimmed == "books.dashboard" && !obj.contains_key("as_of") {
                let today = today_utc();
                let target_as_of = if yr == today.year() { today } else { to };
                obj.insert("as_of".to_string(), Value::String(target_as_of.to_string()));
            }
        }
        if op_trimmed == "books.export.accountant_zip"
            && !obj.contains_key("extended")
            && !obj.contains_key("include_supplemental")
            && !obj.contains_key("include_extended")
            && ws.business_profile() == Some(BusinessProfile::AgFarm)
        {
            obj.insert("extended".to_string(), Value::Bool(true));
        }
        if !is_read {
            let sign_off = bound_sign_off_for_payload(caller, obj);
            obj.insert(
                "sign_off".to_string(),
                serde_json::to_value(sign_off).unwrap_or(Value::Null),
            );
        }
    }

    let dispatch_op = match op_trimmed {
        "books.invoice.create" => "books.invoices.create",
        other => other,
    };

    let result = if dispatch_op == "books.counter.sale" {
        let request = serde_json::from_value(params).map_err(|e| FinanceError::Validation(e.to_string()))?;
        json!(crate::builds_sales::record_counter_sale(&ws, caller.actor, request).map_err(map_books_err)?)
    } else {
        dispatch_json(&ws, dispatch_op, params).map_err(map_books_err)?
    };

    if is_read {
        Ok(FinanceOutcome::read(result))
    } else {
        Ok(FinanceOutcome::write(
            result,
            json!({
                "kind": op_trimmed,
                "company": company.as_str(),
                "synced_events": 0,
                "actor": caller.actor.id,
            }),
        ))
    }
}

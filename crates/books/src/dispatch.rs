use std::path::PathBuf;

use base64::Engine as _;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use bomcad_erp_core::{ErpError, ErpResult};

use crate::accounts::{
    CreateAccountV2Request, create_account, get_company_branding, list_accounts,
    record_opening_balances, record_transfer, rename_account, set_account_active, update_account,
    update_company_branding,
};
use crate::ag_domain::{
    crop_share_landlord_statement, list_ccc_loan_settlements, list_ccc_loans,
    list_coop_equity_redemptions, list_crop_share_leases, list_crop_share_splits,
    list_crop_share_statements, list_enterprise_acres, list_grain_bins, list_grain_contracts,
    list_grain_tickets, list_patronage_dividends, record_ccc_loan, record_crop_share_split,
    record_grain_bin_deposit, record_grain_scale_ticket, record_patronage_dividend,
    redeem_coop_equity, set_enterprise_acres, settle_ccc_loan, upsert_crop_share_lease,
    upsert_grain_contract,
};
use crate::assets_loans::{
    DisposeFixedAssetV2Request, RegisterFixedAssetV2Request,
    amortization_schedule, compute_1099_summary, dispose_fixed_asset_v2, fixed_asset_schedule,
    link_loan_payments, list_fixed_assets, list_loan_draws, list_loan_payments, list_loans,
    list_vendor_tax_profiles, loan_summaries,
    post_reviewed_depreciation, preview_depreciation, record_loan_draw, record_loan_payment,
    record_vendor_1099_payment,
    register_fixed_asset_v2, register_loan, upsert_vendor_tax_profile,
};
use crate::banking::{
    ImportStatementOptionsRequest, complete_reconciliation, create_and_match_from_statement,
    create_split_and_match_from_statement, import_statement_with_options, list_payee_rules,
    list_statement_lines, list_undeposited_receipts, match_statement_line, match_undeposited_batch,
    paper_reconcile_complete, paper_reconcile_history, paper_reconcile_reopen,
    paper_reconcile_status, paper_reconcile_toggle, reconciliation_status, reopen_reconciliation,
    suggest_statement_categorizations, unmatch_statement_line, upsert_payee_rule,
};
use crate::builds_sales::{
    CreateEstimateV2Request, CreateInvoiceV4Request, RecordBuildV2Request,
    RecordCustomerCreditV3Request, RecordCustomerPaymentV2Request, create_customer_invoice_v4,
    create_estimate, create_payment_link, list_builds, list_customer_deposits,
    list_customer_invoices, list_estimates, list_shipments, list_stock, record_build,
    record_customer_credit_v3, record_customer_deposit, record_customer_payment,
    record_processor_payout, record_warranty_rma_exchange, recognize_customer_deposit, ship_goods,
};
use crate::checks::{
    WriteCheckV2Request, build_voucher_check_doc, list_checks, next_check_number, render_check_pdf,
    confirm_check_print, void_check, write_check_v2,
};
use crate::crm_service::{
    DEFAULT_CREW_HOURLY_RATE, DEFAULT_SERVICE_MILEAGE_RATE,
    attach_visit_photo, job_profitability_report, job_profitability_report_with_rates,
    list_chemical_applications, list_recurring_routes, list_route_visits, list_service_customers,
    bill_service, record_route_visit, upsert_recurring_route, upsert_service_customer,
};
use crate::export_zip::{
    build_1099_iris_export_with_branding, build_accountant_zip_bytes_extended,
    import_cpa_adjusting_entries_csv_with_options,
};
use crate::pdf::render_invoice_pdf;
use crate::purchasing::{
    CreatePoV3Request, PayBillV2Request, ReceivePoV2Request, RecordBillV2Request,
    create_purchase_order_v3, list_goods_receipts, list_purchase_orders, list_vendor_bills,
    pay_vendor_bill_v2, receive_purchase_order, record_vendor_bill, record_vendor_credit,
};
use crate::receipts::{approve_receipt, ingest_receipt, list_receipts};
use crate::reports::{
    PostManualJournalV2Request, close_month, dimension_profit_and_loss, evaluate_future_quote,
    financial_statements, list_closed_periods, list_future_quotes, list_journal_entries,
    lock_tax_year, owner_dashboard, post_manual_journal_v2, reopen_month, reverse_journal,
};
use crate::tax_payroll::{
    BoundedUsTaxV2Request, PayrollRegisterImportV2Request, calculate_bounded_us_tax_v2,
    fuel_tax_credit_summary, get_tax_profile, import_payroll_register_v2, list_fuel_purchases,
    list_payroll_imports, payroll_tax_filing_summary, record_fuel_purchase,
    reverse_payroll_register, upsert_tax_profile,
};
use crate::types::{AccountingBasis, ActionSignOff};
use crate::vault::{BooksWorkspace, CreateCompanyRequest};

/// Canonical classifier for read-only vs mutating Books operations.
///
/// Server HTTP middleware (`is_read_only_books_op`) and CLI/FFI callers can rely on this exact
/// list so read-only queries never require a mutation sign-off or write lock.
pub fn is_read_only_books_op(op: &str) -> bool {
    matches!(
        op.trim(),
        "books.vault.summary"
            | "books.vault.export"
            | "books.dashboard"
            | "books.accounts.list"
            | "books.journal.list"
            | "books.cash.plan"
            | "books.po.list"
            | "books.receipts_po.list"
            | "books.bills.list"
            | "books.builds.list"
            | "books.stock.list"
            | "books.estimates.list"
            | "books.shipments.list"
            | "books.invoices.pdf"
            | "books.invoices.list"
            | "books.deposits.list"
            | "books.service.prepaid.list"
            | "books.statements.list"
            | "books.statements.undeposited_list"
            | "books.statements.rules.list"
            | "books.statements.suggest"
            | "books.reconcile.status"
            | "books.reconcile.paper_status"
            | "books.reconcile.paper_history"
            | "books.company.branding"
            | "books.company.branding.get"
            | "books.checks.list"
            | "books.checks.next_number"
            | "books.checks.pdf"
            | "books.service.customers.list"
            | "books.service.routes.list"
            | "books.service.visits.list"
            | "books.service.jobs.list"
            | "books.service.chemical_log"
            | "books.service.profitability"
            | "books.receipts.list"
            | "books.attachments.read"
            | "books.tax.profile.get"
            | "books.tax.quote"
            | "books.payroll.list"
            | "books.payroll.filing_summary"
            | "books.fuel.list"
            | "books.fuel.summary"
            | "books.assets.list"
            | "books.assets.schedule"
            | "books.assets.preview_depreciation"
            | "books.loans.list"
            | "books.loans.draws"
            | "books.loans.payments"
            | "books.loans.amortization"
            | "books.vendors.tax_profile.list"
            | "books.1099.summary"
            | "books.1099.iris_export"
            | "books.reports.statements"
            | "books.reports.account_activity"
            | "books.reports.dimension_pnl"
            | "books.periods.list_closed"
            | "books.period.list_closed"
            | "books.quote.list"
            | "books.export.accountant_zip"
            | "books.ag.grain.bins"
            | "books.ag.grain.bins.list"
            | "books.ag.grain.tickets"
            | "books.ag.grain.tickets.list"
            | "books.ag.grain.contracts"
            | "books.ag.grain.contracts.list"
            | "books.ag.patronage.list"
            | "books.ag.patronage.redemptions.list"
            | "books.ag.ccc_loan.list"
            | "books.ag.ccc_loan.settlements.list"
            | "books.ag.crop_share.leases"
            | "books.ag.crop_share.leases.list"
            | "books.ag.crop_share.list"
            | "books.ag.crop_share.splits.list"
            | "books.ag.crop_share.statement"
            | "books.ag.crop_share.summary"
            | "books.ag.enterprise_acres.list"
    )
}

/// Unified JSON command dispatcher for server and standalone vault callers.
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
        "books.vault.restore" => {
            let archive = req_path(&params, "archive_path")?;
            let dest = req_path(&params, "dest_path")?;
            let (_ws, report) = BooksWorkspace::restore_vault_backup(&archive, &dest)?;
            to_val(report)
        }
        other => {
            let ws = open_ws(&params)?;
            if is_read_only_books_op(other) {
                dispatch_json_with_workspace(&ws, other, params)
            } else {
                ws.transact(|ws| dispatch_json_with_workspace(ws, other, params))
            }
        }
    }
}

/// Dispatches any Books JSON command directly against an already-open [`BooksWorkspace`]
/// (including a single-DB `TenantDb`-mounted workspace via [`BooksWorkspace::open_on_tenant_db`],
/// with zero shadow `server.sqlite`!).
///
/// All mutating ops run inside [`BooksWorkspace::transact`] (which uses `begin_write`/`commit_write`
/// on standalone vaults and executes directly without pre-locking `TenantDb.writer` on tenant DBs).
pub fn dispatch_json_with_workspace(
    ws: &BooksWorkspace,
    op: &str,
    mut params: Value,
) -> ErpResult<Value> {
    normalize_top_level_sign_off(&mut params);

    match op.trim() {
        "books.vault.create" | "books.vault.restore" => Err(ErpError::Validation(format!(
            "operation '{}' creates a standalone vault directory and cannot be executed on an already-mounted workspace",
            op.trim()
        ))),
        "books.vault.summary" => to_val(ws.summary()?),
        "books.vault.export" => {
            let dest = req_path(&params, "dest_path")?;
            to_val(ws.export_vault_backup(&dest)?)
        }
        "books.dashboard" => {
            let as_of = opt_date(&params, "as_of")?.unwrap_or_else(today_utc);
            to_val(owner_dashboard(ws, as_of)?)
        }
        "books.accounts.list" => {
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_accounts(ws, as_of)?)
        }
        "books.accounts.create" => {
            post_ws(ws, &params, |ws, r: CreateAccountV2Request| {
                create_account(ws, r)
            })
        }
        "books.company.branding" | "books.company.branding.get" => {
            to_val(get_company_branding(ws))
        }
        "books.company.branding.set" | "books.company.branding.update" => {
            post_ws(ws, &params, update_company_branding)
        }
        "books.accounts.rename" => post_ws(ws, &params, rename_account),
        "books.accounts.update" => post_ws(ws, &params, update_account),
        "books.accounts.deactivate" => post_ws(ws, &params, set_account_active),
        "books.opening.record" => post_ws(ws, &params, record_opening_balances),
        "books.transfer.record" => post_ws(ws, &params, record_transfer),
        "books.journal.list" => to_val(list_journal_entries(ws, parse_req(&params)?)?),
        "books.cash.plan" => to_val(crate::cash_plan::schedule(ws, parse_req(&params)?)?),
        "books.journal.post" => {
            post_ws::<PostManualJournalV2Request, _>(ws, &params, post_manual_journal_v2)
        }
        "books.journal.reverse" => post_ws(ws, &params, reverse_journal),
        "books.po.create" | "books.po.upsert" => {
            post_ws::<CreatePoV3Request, _>(ws, &params, create_purchase_order_v3)
        }
        "books.po.list" => to_val(list_purchase_orders(ws)?),
        "books.po.receive" => post_ws(ws, &params, |ws, r: ReceivePoV2Request| {
            receive_purchase_order(ws, r)
        }),
        "books.receipts_po.list" => to_val(list_goods_receipts(ws)?),
        "books.bills.record" => post_ws(ws, &params, |ws, r: RecordBillV2Request| {
            record_vendor_bill(ws, r)
        }),
        "books.bills.pay" => post_ws::<PayBillV2Request, _>(ws, &params, pay_vendor_bill_v2),
        "books.bills.credit" => post_ws(ws, &params, record_vendor_credit),
        "books.bills.list" => {
            let as_of = opt_date(&params, "as_of")?.unwrap_or_else(today_utc);
            to_val(list_vendor_bills(ws, as_of)?)
        }
        "books.builds.record" => post_ws(ws, &params, |ws, r: RecordBuildV2Request| {
            record_build(ws, r)
        }),
        "books.builds.list" => to_val(list_builds(ws)?),
        "books.stock.list" => {
            let as_of = opt_date(&params, "as_of")?.unwrap_or(NaiveDate::MAX);
            to_val(list_stock(ws, as_of)?)
        }
        "books.estimates.create" => post_ws(ws, &params, |ws, r: CreateEstimateV2Request| {
            create_estimate(ws, r)
        }),
        "books.estimates.list" => to_val(list_estimates(ws)?),
        "books.shipments.record" => post_ws(ws, &params, ship_goods),
        "books.shipments.list" => to_val(list_shipments(ws)?),
        "books.invoices.create" => {
            post_ws::<CreateInvoiceV4Request, _>(ws, &params, create_customer_invoice_v4)
        }
        "books.invoices.apply_credit" => post_ws(ws, &params, crate::builds_sales::apply_customer_credit),
        "books.invoices.credit" => {
            post_ws::<RecordCustomerCreditV3Request, _>(ws, &params, record_customer_credit_v3)
        }
        "books.rma.warranty_exchange" => post_ws(ws, &params, record_warranty_rma_exchange),
        "books.invoices.pdf" => {
            let inv_id = req_str(&params, "invoice_id")?;
            let (filename, bytes) = render_invoice_pdf(
                ws, &inv_id, opt_date(&params, "as_of")?, opt_bool(&params, "gift").unwrap_or(false),
            )?;
            Ok(json!({
                "invoice_id": inv_id,
                "filename": filename,
                "mime_type": "application/pdf",
                "size_bytes": bytes.len(),
                "pdf_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            }))
        }
        "books.invoices.list" => {
            let as_of = opt_date(&params, "as_of")?.unwrap_or_else(today_utc);
            to_val(list_customer_invoices(ws, as_of)?)
        }
        "books.deposits.record" | "books.service.prepaid.record" => {
            post_ws(ws, &params, record_customer_deposit)
        }
        "books.deposits.recognize"
        | "books.deposits.apply"
        | "books.service.prepaid.recognize"
        | "books.service.prepaid.apply" => post_ws(ws, &params, recognize_customer_deposit),
        "books.deposits.list" | "books.service.prepaid.list" => to_val(list_customer_deposits(ws)?),
        "books.payments.link" => post_ws(ws, &params, create_payment_link),
        "books.payments.collect" => {
            post_ws(ws, &params, |ws, r: RecordCustomerPaymentV2Request| {
                record_customer_payment(ws, r)
            })
        }
        "books.payments.payout" => post_ws(ws, &params, record_processor_payout),
        "books.statements.import" => {
            post_ws::<ImportStatementOptionsRequest, _>(ws, &params, import_statement_with_options)
        }
        "books.statements.list" => {
            let acct = req_str(&params, "account_code")?;
            to_val(list_statement_lines(ws, &acct)?)
        }
        "books.statements.match" => post_ws(ws, &params, match_statement_line),
        "books.statements.unmatch" => post_ws(ws, &params, unmatch_statement_line),
        "books.statements.create_and_match" => {
            post_ws(ws, &params, create_and_match_from_statement)
        }
        "books.statements.split_and_match" => {
            post_ws(ws, &params, create_split_and_match_from_statement)
        }
        "books.statements.undeposited_list" => {
            let acct = opt_str(&params, "undeposited_account");
            to_val(list_undeposited_receipts(ws, acct.as_deref())?)
        }
        "books.statements.undeposited_batch" => post_ws(ws, &params, match_undeposited_batch),
        "books.statements.rules.upsert" => post_ws(ws, &params, upsert_payee_rule),
        "books.statements.rules.list" => to_val(list_payee_rules(ws)?),
        "books.statements.suggest" => {
            let acct = req_str(&params, "account_code")?;
            to_val(suggest_statement_categorizations(ws, &acct)?)
        }
        "books.reconcile.status" => to_val(reconciliation_status(ws, parse_req(&params)?)?),
        "books.reconcile.complete" => post_ws(ws, &params, complete_reconciliation),
        "books.reconcile.reopen" => post_ws(ws, &params, reopen_reconciliation),
        "books.reconcile.paper_status" => to_val(paper_reconcile_status(ws, parse_req(&params)?)?),
        "books.reconcile.paper_toggle" => post_ws(ws, &params, paper_reconcile_toggle),
        "books.reconcile.paper_complete" => post_ws(ws, &params, paper_reconcile_complete),
        "books.reconcile.paper_history" => {
            to_val(paper_reconcile_history(ws, parse_req(&params)?)?)
        }
        "books.reconcile.paper_reopen" => post_ws(ws, &params, paper_reconcile_reopen),
        "books.checks.write" => post_ws::<WriteCheckV2Request, _>(ws, &params, write_check_v2),
        "books.checks.confirm_print" => post_ws(ws, &params, confirm_check_print),
        "books.checks.void" => post_ws(ws, &params, void_check),
        "books.checks.list" => to_val(list_checks(ws)?),
        "books.checks.next_number" => {
            let acct = opt_str(&params, "bank_account_code")
                .or_else(|| opt_str(&params, "account_code"))
                .unwrap_or_else(|| "1100".to_string());
            let next = next_check_number(ws, &acct)?;
            Ok(json!({
                "bank_account_code": acct,
                "next_check_number": next,
            }))
        }
        "books.checks.pdf" => {
            let check_ref = opt_str(&params, "check_id")
                .or_else(|| opt_str(&params, "check_number"))
                .ok_or_else(|| {
                    ErpError::Validation(
                        "missing required string field 'check_id' or 'check_number'".to_string(),
                    )
                })?;
            let doc = build_voucher_check_doc(ws, &check_ref)?;
            let bytes = render_check_pdf(ws, &check_ref)?;
            Ok(json!({
                "check_id": check_ref,
                "check_number": doc.check_number,
                "filename": format!("check-{}.pdf", doc.check_number),
                "mime_type": "application/pdf",
                "size_bytes": bytes.len(),
                "voucher_doc": doc,
                "pdf_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            }))
        }
        "books.service.customers.upsert" => post_ws(ws, &params, upsert_service_customer),
        "books.service.customers.list" => to_val(list_service_customers(ws)?),
        "books.service.routes.upsert" => post_ws(ws, &params, upsert_recurring_route),
        "books.service.routes.list" => to_val(list_recurring_routes(ws)?),
        "books.service.visits.record" | "books.crm.record_visit" => {
            post_ws(ws, &params, record_route_visit)
        }
        "books.service.visits.attach_photo" => post_ws(ws, &params, attach_visit_photo),
        "books.service.jobs.list" => to_val(crate::crm_service::list_jobs(ws)?),
        "books.service.visits.cancel_return" => post_ws(ws, &params, crate::crm_service::cancel_return),
        "books.service.visits.revise" => post_ws(ws, &params, crate::crm_service::revise_visits),
        "books.service.visits.move" => post_ws(ws, &params, crate::crm_service::move_visits),
        "books.service.visits.schedule" => post_ws(ws, &params, crate::crm_service::schedule_visit),
        "books.service.visits.complete" => post_ws(ws, &params, crate::crm_service::complete_visit),
        "books.service.visits.list" => to_val(list_route_visits(ws)?),
        "books.service.chemical_log" => {
            let from = opt_date(&params, "from")?;
            let to = opt_date(&params, "to")?;
            to_val(list_chemical_applications(ws, from, to)?)
        }
        "books.service.batch_invoice" => post_ws(ws, &params, bill_service),
        "books.service.profitability" => {
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
            let crew_rate = opt_decimal(&params, "crew_hourly_rate")?;
            let mile_rate = opt_decimal(&params, "mileage_rate")?;
            let report = match (crew_rate, mile_rate) {
                (Some(cr), Some(mr)) => job_profitability_report_with_rates(ws, from, to, cr, mr)?,
                (Some(cr), None) => job_profitability_report_with_rates(
                    ws,
                    from,
                    to,
                    cr,
                    DEFAULT_SERVICE_MILEAGE_RATE
                        .parse::<Decimal>()
                        .unwrap_or_default(),
                )?,
                (None, Some(mr)) => job_profitability_report_with_rates(
                    ws,
                    from,
                    to,
                    DEFAULT_CREW_HOURLY_RATE
                        .parse::<Decimal>()
                        .unwrap_or_default(),
                    mr,
                )?,
                (None, None) => job_profitability_report(ws, from, to)?,
            };
            to_val(report)
        }
        "books.receipts.ingest" => post_ws(ws, &params, ingest_receipt),
        "books.receipts.approve" => post_ws(ws, &params, approve_receipt),
        "books.receipts.list" => to_val(list_receipts(ws)?),
        "books.attachments.read" => {
            let att_id = req_str(&params, "attachment_id")?;
            let (meta, bytes) = ws.read_attachment(&att_id)?;
            Ok(json!({
                "meta": meta,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            }))
        }
        "books.tax.profile.upsert" => post_ws(ws, &params, upsert_tax_profile),
        "books.tax.profile.get" => to_val(get_tax_profile(ws)?),
        "books.tax.quote" => to_val(calculate_bounded_us_tax_v2(
            ws,
            parse_req::<BoundedUsTaxV2Request>(&params)?,
        )?),
        "books.payroll.import" => {
            post_ws::<PayrollRegisterImportV2Request, _>(ws, &params, import_payroll_register_v2)
        }
        "books.payroll.reverse" => post_ws(ws, &params, reverse_payroll_register),
        "books.payroll.list" => to_val(list_payroll_imports(ws)?),
        "books.payroll.filing_summary" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(payroll_tax_filing_summary(ws, year)?)
        }
        "books.fuel.record" => post_ws(ws, &params, record_fuel_purchase),
        "books.fuel.list" => {
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_fuel_purchases(ws, year)?)
        }
        "books.fuel.summary" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(fuel_tax_credit_summary(ws, year)?)
        }
        "books.assets.register" => {
            post_ws::<RegisterFixedAssetV2Request, _>(ws, &params, register_fixed_asset_v2)
        }
        "books.assets.list" => to_val(list_fixed_assets(ws)?),
        "books.assets.preview_depreciation" => to_val(preview_depreciation(ws, &parse_req(&params)?)?),
        "books.assets.depreciate" => {
            let reviewed = params.get("reviewed").map(parse_req).transpose()?;
            to_val(post_reviewed_depreciation(ws, parse_req(&params)?, reviewed)?)
        }
        "books.assets.dispose" => {
            post_ws::<DisposeFixedAssetV2Request, _>(ws, &params, dispose_fixed_asset_v2)
        }
        "books.assets.schedule" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(fixed_asset_schedule(ws, year)?)
        }
        "books.loans.register" => post_ws(ws, &params, register_loan),
        "books.loans.list" => to_val(loan_summaries(ws)?),
        "books.loans.link_payments" => post_ws(ws, &params, link_loan_payments),
        "books.loans.draw" => post_ws(ws, &params, record_loan_draw),
        "books.loans.draws" => {
            let loan_id = opt_str(&params, "loan_id");
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_loan_draws(ws, loan_id.as_deref(), year)?)
        }
        "books.loans.payment" => post_ws(ws, &params, record_loan_payment),
        "books.loans.payments" => {
            let loan_id = opt_str(&params, "loan_id");
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_loan_payments(ws, loan_id.as_deref(), year)?)
        }
        "books.loans.amortization" => {
            let loan_id = req_str(&params, "loan_id")?;
            let loans = list_loans(ws)?;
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
        "books.vendors.tax_profile.upsert" => post_ws(ws, &params, upsert_vendor_tax_profile),
        "books.vendors.tax_profile.list" => to_val(list_vendor_tax_profiles(ws)?),
        "books.1099.payment.record" => post_ws(ws, &params, record_vendor_1099_payment),
        "books.1099.summary" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(compute_1099_summary(ws, year)?)
        }
        "books.1099.iris_export" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            let preview_only = opt_bool(&params, "preview")
                .or_else(|| opt_bool(&params, "preview_only"))
                .unwrap_or(false);
            to_val(build_1099_iris_export_with_branding(ws, year, preview_only)?)
        }
        "books.reports.statements" => {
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
            to_val(financial_statements(ws, from, to, basis)?)
        }
        "books.reports.account_activity" => to_val(crate::reports::account_activity(ws, parse_req(&params)?)?),
        "books.reports.dimension_pnl" => {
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
            to_val(dimension_profit_and_loss(ws, from, to, basis, dim_key)?)
        }
        "books.quote.compare" => post_ws(ws, &params, evaluate_future_quote),
        "books.quote.list" => to_val(list_future_quotes(ws)?),
        "books.period.close" => post_ws(ws, &params, close_month),
        "books.period.reopen" => post_ws(ws, &params, reopen_month),
        "books.periods.list_closed" | "books.period.list_closed" => {
            to_val(list_closed_periods(ws)?)
        }
        "books.periods.lock_year" | "books.period.lock_year" => post_ws(ws, &params, lock_tax_year),
        "books.export.accountant_zip" => {
            let to = opt_date(&params, "to")?.unwrap_or_else(today_utc);
            let from = opt_date(&params, "from")?
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
            let profile = opt_str(&params, "profile").unwrap_or_else(|| "auto".to_string());
            let include_supplemental = opt_bool(&params, "include_supplemental")
                .or_else(|| opt_bool(&params, "extended"))
                .unwrap_or(false);
            let artifact =
                build_accountant_zip_bytes_extended(ws, from, to, &profile, include_supplemental)?;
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
            let period_13 = opt_bool(&params, "period_13").unwrap_or(false);
            let sign_off: ActionSignOff = match params.get("sign_off") {
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| ErpError::Validation(format!("invalid sign_off: {e}")))?,
                None => ActionSignOff::default(),
            };
            to_val(import_cpa_adjusting_entries_csv_with_options(
                ws, &csv_text, period_13, sign_off,
            )?)
        }
        // Agricultural / Farm Domain (`ag_domain.rs`)
        "books.ag.grain.deposit" | "books.ag.grain.bin.deposit" => {
            post_ws(ws, &params, record_grain_bin_deposit)
        }
        "books.ag.grain.bins" | "books.ag.grain.bins.list" => to_val(list_grain_bins(ws)?),
        "books.ag.grain.contract.upsert" => post_ws(ws, &params, upsert_grain_contract),
        "books.ag.grain.contracts" | "books.ag.grain.contracts.list" => {
            to_val(list_grain_contracts(ws)?)
        }
        "books.ag.grain.ticket.record" => post_ws(ws, &params, record_grain_scale_ticket),
        "books.ag.grain.tickets" | "books.ag.grain.tickets.list" => {
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_grain_tickets(ws, year)?)
        }
        "books.ag.patronage.record" => post_ws(ws, &params, record_patronage_dividend),
        "books.ag.patronage.redeem" => post_ws(ws, &params, redeem_coop_equity),
        "books.ag.patronage.list" => {
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_patronage_dividends(ws, year)?)
        }
        "books.ag.patronage.redemptions.list" => {
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_coop_equity_redemptions(ws, year)?)
        }
        "books.ag.ccc_loan.record" => post_ws(ws, &params, record_ccc_loan),
        "books.ag.ccc_loan.settle" => post_ws(ws, &params, settle_ccc_loan),
        "books.ag.ccc_loan.list" => to_val(list_ccc_loans(ws)?),
        "books.ag.ccc_loan.settlements.list" => {
            let loan_id = opt_str(&params, "loan_id");
            to_val(list_ccc_loan_settlements(ws, loan_id.as_deref())?)
        }
        "books.ag.crop_share.lease.upsert" => post_ws(ws, &params, upsert_crop_share_lease),
        "books.ag.crop_share.leases"
        | "books.ag.crop_share.leases.list"
        | "books.ag.crop_share.list" => to_val(list_crop_share_leases(ws)?),
        "books.ag.crop_share.split.record" | "books.ag.crop_share.record" => {
            post_ws(ws, &params, record_crop_share_split)
        }
        "books.ag.crop_share.splits.list" => {
            let lease_id = opt_str(&params, "lease_id");
            let year = opt_i32(&params, "tax_year")?.or(opt_i32(&params, "year")?);
            to_val(list_crop_share_splits(ws, lease_id.as_deref(), year)?)
        }
        "books.ag.crop_share.statement" => {
            let lease_id = req_str(&params, "lease_id")?;
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(crop_share_landlord_statement(ws, &lease_id, year)?)
        }
        "books.ag.crop_share.summary" => {
            let year = opt_i32(&params, "tax_year")?
                .or(opt_i32(&params, "year")?)
                .unwrap_or_else(|| today_utc().year());
            to_val(list_crop_share_statements(ws, year)?)
        }
        "books.ag.enterprise_acres.list" => to_val(list_enterprise_acres(ws)?),
        "books.ag.enterprise_acres.set" => post_ws(ws, &params, set_enterprise_acres),
        other => Err(ErpError::NotFound(format!(
            "unknown Books operation '{other}'"
        ))),
    }
}

fn today_utc() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

fn post_ws<T: DeserializeOwned, R: serde::Serialize>(
    ws: &BooksWorkspace,
    params: &Value,
    command: fn(&BooksWorkspace, T) -> ErpResult<R>,
) -> ErpResult<Value> {
    let request = parse_req(params)?;
    to_val(command(ws, request)?)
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

fn opt_bool(params: &Value, key: &str) -> Option<bool> {
    match params.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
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
                    .map_err(|_| {
                        ErpError::Validation(format!("invalid integer '{trimmed}' for '{key}'"))
                    })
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
                trimmed.parse::<Decimal>().map(Some).map_err(|_| {
                    ErpError::Validation(format!("invalid decimal '{trimmed}' for '{key}'"))
                })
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
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map(Some).map_err(|_| {
            ErpError::Validation(format!("invalid date '{s}' for '{key}'; expected YYYY-MM-DD"))
        }),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use chrono::Duration;

    use super::*;

    #[test]
    fn omitted_as_of_uses_today_so_current_bills_and_invoices_are_not_overdue() {
        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            tenant_db,
            CompanyCode::new("US01"),
            dir.path().join("attachments"),
            None,
        )
        .unwrap();

        let issue_date = today_utc();
        let due_date = issue_date + Duration::days(30);
        let past_due_as_of = due_date + Duration::days(15);

        dispatch_json_with_workspace(
            &ws,
            "books.bills.record",
            json!({
                "bill_id": "BILL-CURRENT-1",
                "date": issue_date.to_string(),
                "due_date": due_date.to_string(),
                "vendor_id": "V-SHOP",
                "vendor_name": "Shop Supply Co.",
                "offset_account": "6320",
                "description": "Shop consumables",
                "amount": "150.00",
                "confirmed": true
            }),
        )
        .unwrap();

        dispatch_json_with_workspace(
            &ws,
            "books.invoices.create",
            json!({
                "invoice_id": "INV-CURRENT-1",
                "date": issue_date.to_string(),
                "due_date": due_date.to_string(),
                "customer_id": "C-ACME",
                "customer_name": "Acme Customer",
                "lines": [{
                    "description": "Field service visit",
                    "quantity": "1",
                    "unit_price": "250.00",
                    "is_service": true
                }],
                "confirmed": true
            }),
        )
        .unwrap();

        // Omitting `as_of` defaults to today UTC: future-due items must be "open", never "overdue".
        let bills_today = dispatch_json_with_workspace(&ws, "books.bills.list", json!({})).unwrap();
        let bill = bills_today["bills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["bill_id"] == "BILL-CURRENT-1")
            .unwrap();
        assert_eq!(bill["status"], "open");
        assert_eq!(bill["days_past_due"], 0);

        let invs_today =
            dispatch_json_with_workspace(&ws, "books.invoices.list", json!({})).unwrap();
        let inv = invs_today["invoices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["invoice_id"] == "INV-CURRENT-1")
            .unwrap();
        assert_eq!(inv["status"], "open");
        assert_eq!(inv["days_past_due"], 0);

        // Explicit future `as_of` past due date still marks both overdue cleanly.
        let bills_late = dispatch_json_with_workspace(
            &ws,
            "books.bills.list",
            json!({ "as_of": past_due_as_of.to_string() }),
        )
        .unwrap();
        assert_eq!(bills_late["bills"][0]["status"], "overdue");
        assert_eq!(bills_late["bills"][0]["days_past_due"], 15);

        let invs_late = dispatch_json_with_workspace(
            &ws,
            "books.invoices.list",
            json!({ "as_of": past_due_as_of.to_string() }),
        )
        .unwrap();
        assert_eq!(invs_late["invoices"][0]["status"], "overdue");
        assert_eq!(invs_late["invoices"][0]["days_past_due"], 15);
    }
}

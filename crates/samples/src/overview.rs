use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use bomcad_books::{
    AccountRole, AccountingBasis, financial_statements, list_accounts, list_customer_invoices,
    list_vendor_bills,
};
use bomcad_copilots::hydrate_live_tenant_mrp;
use bomcad_erp_core::{Actor, Authorizer, CompanyCode, Permission, PlantId};
use bomcad_ledger::{RemnantLedger, RemnantStatus};
use bomcad_master::{
    BusinessProfile, CompanyRecord, ItemRecord, ListQuery, MasterStore, PlannedOrderRecord,
    PlannedOrderStatus, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus, WorkOrderRecord, WorkOrderStatus, has_master_schema,
};
use bomcad_mrp::{MrpExceptionKind, run_mrp_v2};
use bomcad_platform_db::TenantDb;
use bomcad_quality::QualityEngine;
use bomcad_quality::service::certification::InspectionSheet;
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::helpers::{
    accounting_basis_label, default_accounting_basis_for_profile, default_area_for_profile,
    open_books_workspace, parse_business_profile_flex,
};
use crate::{SampleError, SampleResult};

const OVERVIEW_WRITER: &str = "bomcad-overview";

/// Query parameters for cross-domain tenant overview metrics.
#[derive(Debug, Default, Deserialize)]
pub struct TenantOverviewParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub basis: Option<String>,
}

fn parse_optional_basis(raw: Option<&str>) -> SampleResult<Option<AccountingBasis>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "cash" => Ok(Some(AccountingBasis::Cash)),
            "accrual" => Ok(Some(AccountingBasis::Accrual)),
            other => Err(SampleError::Validation(format!(
                "invalid accounting_basis '{other}'; expected 'cash' or 'accrual'"
            ))),
        },
    }
}

fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> SampleResult<CompanyCode> {
    if let Some(co) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(co));
    }
    if let Ok(Some(first)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|c| c.data.company_code)
            .find(|c| actor.can_access_scope(c, None)))
    }) {
        return Ok(first);
    }
    if let Ok(known) = db.known_companies()
        && let Some(co) = known.into_iter().find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }
    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }
    Ok(CompanyCode::new("US01"))
}

/// Computes live cross-domain tenant overview metrics across Books, Master, MRP, Quality,
/// Inventory Remnants, Maintenance, and Proposals.
pub fn compute_tenant_overview(
    tenant_slug: &str,
    tenant_dir: &Path,
    db: &Arc<TenantDb>,
    actor: &Actor,
    params: &TenantOverviewParams,
) -> SampleResult<Value> {
    let company = resolve_company_code(db, actor, params.company.as_deref())?;
    Authorizer::check(actor, Permission::ReadAll, &company, None)?;

    let as_of = match params
        .as_of
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
            SampleError::Validation(format!("invalid as_of date '{raw}'; expected YYYY-MM-DD"))
        })?,
        None => match params.tax_year {
            Some(yr) => NaiveDate::from_ymd_opt(yr, 12, 31)
                .ok_or_else(|| SampleError::Validation(format!("invalid tax_year '{yr}'")))?,
            None => Utc::now().date_naive(),
        },
    };
    let ytd_start = NaiveDate::from_ymd_opt(params.tax_year.unwrap_or(as_of.year()), 1, 1)
        .unwrap_or(as_of);

    let mut health = db.health_stats()?;
    health.db_path = None;

    let (master_counts, accounts_count) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok((BTreeMap::new(), 0u64));
        }
        let counts = MasterStore::count_by_kind(conn, Some(company.as_str()), false)?;
        let mapped: BTreeMap<String, u64> = counts
            .into_iter()
            .map(|(k, v)| (k.as_str().to_string(), v))
            .collect();
        let accts = MasterStore::list_accounts(conn, company.as_str(), false)?.len() as u64;
        Ok((mapped, accts))
    })?;

    let pending_proposals = db.query_proposals(&company, Some("pending_approval"))?;
    let verified_proposals_count = pending_proposals
        .iter()
        .filter(|p| p.verification_passed)
        .count();
    let all_proposals = db.query_proposals(&company, None)?;
    let mut pending_by_area: BTreeMap<String, u64> = BTreeMap::new();
    for p in &pending_proposals {
        *pending_by_area.entry(p.area.clone()).or_insert(0) += 1;
    }

    let active_outages = db.query_pm_outages(&company, None, true)?;
    let visible_active_outages = active_outages
        .iter()
        .filter(|o| {
            o.plant.trim().is_empty()
                || actor.can_access_scope(&company, Some(&PlantId::new(&o.plant)))
        })
        .count();

    let remnant_ledger = RemnantLedger::project_from_store(db.as_ref(), &company)?;
    let remnant_count = remnant_ledger
        .all()
        .filter(|r| {
            r.status == RemnantStatus::Available
                && r.remaining_length_in > Decimal::ZERO
                && actor.can_access_scope(&r.company, Some(&r.plant))
        })
        .count();

    let mut qm_engine = QualityEngine::new(OVERVIEW_WRITER);
    qm_engine.replay_from_store(db.as_ref(), Some(&company))?;

    let co_query = ListQuery {
        company: Some(company.as_str().to_string()),
        include_archived: false,
        limit: Some(1_000),
        ..Default::default()
    };
    let work_orders = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
        Ok(MasterStore::list::<WorkOrderRecord>(conn, &co_query)?.items)
    })?;

    let coc_blocked_count = work_orders
        .iter()
        .filter(|wo| {
            matches!(
                wo.data.status,
                WorkOrderStatus::Released
                    | WorkOrderStatus::InProgress
                    | WorkOrderStatus::OnHold
                    | WorkOrderStatus::Completed
            ) && actor.can_access_scope(&company, Some(&wo.data.plant_id))
        })
        .map(|wo| InspectionSheet::read(db.as_ref(), &qm_engine, (&wo.data).into()))
        .try_fold(0usize, |count, sheet| {
            sheet.map(|s| count + usize::from(s.blocked.is_some()))
        })?;

    let resolved_triage_keys: BTreeSet<String> = db
        .list_mrp_exception_triage(&company)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| {
            t.status.eq_ignore_ascii_case("resolved") || t.status.eq_ignore_ascii_case("closed")
        })
        .map(|t| t.exception_key.trim().to_ascii_lowercase())
        .collect();

    let live_mrp_exceptions = hydrate_live_tenant_mrp(db.as_ref(), &company, None, as_of, None)
        .ok()
        .and_then(|hydrated| {
            if hydrated.mrp_input.parts.is_empty() {
                return None;
            }
            run_mrp_v2(&hydrated.mrp_input).ok().map(|output| {
                output
                    .exceptions
                    .iter()
                    .filter(|exc| {
                        exc.plant
                            .as_ref()
                            .is_none_or(|pl| actor.can_access_scope(&company, Some(pl)))
                    })
                    .filter(|exc| {
                        let kind_key = match exc.kind {
                            MrpExceptionKind::Shortage => "shortage",
                            MrpExceptionKind::PastDue => "past_due",
                            MrpExceptionKind::Expedite => "expedite",
                            MrpExceptionKind::Defer => "defer",
                            MrpExceptionKind::Cancel => "cancel",
                            MrpExceptionKind::SafetyStockBreach => "safety_stock_breach",
                        };
                        let plant_str = exc.plant.as_ref().map(|p| p.as_str()).unwrap_or("");
                        let pipe_key = format!(
                            "{}|{}|{}|{}|{}",
                            exc.part_id.as_str(),
                            plant_str,
                            kind_key,
                            exc.reference_id,
                            exc.date
                        )
                        .to_ascii_lowercase();
                        let ref_kind_key =
                            format!("{kind_key}:{}", exc.reference_id).to_ascii_lowercase();
                        let part_kind_key =
                            format!("{kind_key}:{}", exc.part_id.as_str()).to_ascii_lowercase();
                        let raw_ref_key = exc.reference_id.trim().to_ascii_lowercase();
                        !resolved_triage_keys.contains(&pipe_key)
                            && !resolved_triage_keys.contains(&ref_kind_key)
                            && !resolved_triage_keys.contains(&part_kind_key)
                            && !resolved_triage_keys.contains(&raw_ref_key)
                    })
                    .count()
            })
        });

    let md07_exceptions = if let Some(count) = live_mrp_exceptions {
        count
    } else {
        let (purchase_orders, sales_orders, planned_orders, items) = db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new()));
            }
            let pos = MasterStore::list::<PurchaseOrderRecord>(conn, &co_query)?.items;
            let sos = MasterStore::list::<SalesOrderRecord>(conn, &co_query)?.items;
            let plos = MasterStore::list::<PlannedOrderRecord>(conn, &co_query)?.items;
            let its = MasterStore::list::<ItemRecord>(conn, &co_query)?.items;
            Ok((pos, sos, plos, its))
        })?;
        let mut raw_md07_exceptions: usize = 0;
        for wo in &work_orders {
            if matches!(
                wo.data.status,
                WorkOrderStatus::Planned
                    | WorkOrderStatus::Released
                    | WorkOrderStatus::InProgress
                    | WorkOrderStatus::OnHold
            ) && wo.data.due_date < as_of
                && actor.can_access_scope(&company, Some(&wo.data.plant_id))
            {
                raw_md07_exceptions += 1;
            }
        }
        for po in &purchase_orders {
            if matches!(
                po.data.status,
                PurchaseOrderStatus::Draft
                    | PurchaseOrderStatus::Issued
                    | PurchaseOrderStatus::PartiallyReceived
            ) && po.data.expected_date.is_some_and(|d| d < as_of)
                && actor.can_access_scope(&company, Some(&po.data.plant_id))
            {
                raw_md07_exceptions += 1;
            }
        }
        for so in &sales_orders {
            if matches!(
                so.data.status,
                SalesOrderStatus::Confirmed
                    | SalesOrderStatus::InProduction
                    | SalesOrderStatus::PartiallyShipped
            ) && so.data.requested_date.is_some_and(|d| d < as_of)
                && actor.can_access_scope(&company, Some(&so.data.plant_id))
            {
                raw_md07_exceptions += 1;
            }
        }
        for plo in &planned_orders {
            if matches!(
                plo.data.status,
                PlannedOrderStatus::Planned | PlannedOrderStatus::Firmed
            ) && (plo.data.start_date < as_of || plo.data.due_date < as_of)
                && actor.can_access_scope(&company, Some(&plo.data.plant_id))
            {
                raw_md07_exceptions += 1;
            }
        }

        let stock_rows = db.query_stock_positions(&company, None, None)?;
        let mut unrestricted_by_plant_part: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        for row in &stock_rows {
            let bucket_low = row.bucket.trim().to_ascii_lowercase();
            if bucket_low == "unrestricted" || bucket_low.contains("unrestricted") {
                let qty = Decimal::from_str(row.qty_str.trim()).unwrap_or(Decimal::ZERO);
                *unrestricted_by_plant_part
                    .entry((row.plant.clone(), row.part_id.clone()))
                    .or_insert(Decimal::ZERO) += qty;
            }
        }
        for item in &items {
            for (plant_id, mrp) in &item.data.plant_mrp {
                let pid = PlantId::new(plant_id);
                if !actor.can_access_scope(&company, Some(&pid)) {
                    continue;
                }
                let threshold = mrp
                    .reorder_point
                    .unwrap_or(Decimal::ZERO)
                    .max(mrp.safety_stock);
                if threshold > Decimal::ZERO {
                    let on_hand = unrestricted_by_plant_part
                        .get(&(plant_id.clone(), item.data.id.as_str().to_string()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    if on_hand < threshold {
                        raw_md07_exceptions += 1;
                    }
                }
            }
        }
        raw_md07_exceptions.saturating_sub(resolved_triage_keys.len())
    };

    let ws = open_books_workspace(tenant_dir, db, &company)?;
    let books_accounts = list_accounts(&ws, as_of)?;
    let cash_balance: Decimal = books_accounts
        .iter()
        .filter(|a| matches!(a.role, AccountRole::Bank | AccountRole::ProcessorClearing))
        .map(|a| a.balance)
        .sum();
    let credit_card_balance: Decimal = books_accounts
        .iter()
        .filter(|a| matches!(a.role, AccountRole::CreditCard))
        .map(|a| a.balance)
        .sum();
    let ar_report = list_customer_invoices(&ws, as_of)?;
    let ap_report = list_vendor_bills(&ws, as_of)?;
    let tenant_profile = ws
        .business_profile()
        .or_else(|| {
            health
                .business_profile
                .as_deref()
                .and_then(|raw| parse_business_profile_flex(raw).ok())
        })
        .unwrap_or(BusinessProfile::SmbGeneral);
    let overview_basis = parse_optional_basis(params.basis.as_deref())?
        .unwrap_or_else(|| default_accounting_basis_for_profile(tenant_profile));
    let statements = financial_statements(&ws, ytd_start, as_of, overview_basis)?;

    let open_invoice_count = ar_report
        .invoices
        .iter()
        .filter(|i| i.open_amount > Decimal::ZERO)
        .count();
    let open_bill_count = ap_report
        .bills
        .iter()
        .filter(|b| b.open_amount > Decimal::ZERO)
        .count();

    let books_json = json!({
        "currency": ws.currency().as_str(),
        "accounting_basis": accounting_basis_label(overview_basis),
        "tax_year": as_of.year(),
        "cash_balance": cash_balance.to_string(),
        "checking_balance": statements.checking_balance.to_string(),
        "processor_balance": statements.processor_balance.to_string(),
        "credit_card_balance": credit_card_balance.to_string(),
        "operating_loc_balance": statements.operating_loc_balance.to_string(),
        "ar_open_total": ar_report.total_open_invoices.to_string(),
        "ar_balance": ar_report.total_open_invoices.to_string(),
        "ar_overdue_total": ar_report.total_overdue_invoices.to_string(),
        "ar_open_invoice_count": open_invoice_count,
        "open_invoices_count": open_invoice_count,
        "ap_open_total": ap_report.total_open_bills.to_string(),
        "ap_balance": ap_report.total_open_bills.to_string(),
        "ap_overdue_total": ap_report.total_overdue_bills.to_string(),
        "ap_open_bill_count": open_bill_count,
        "open_bills_count": open_bill_count,
        "total_assets": statements.balance_sheet.total_assets.to_string(),
        "total_liabilities": statements.balance_sheet.total_liabilities.to_string(),
        "total_equity": statements.balance_sheet.total_equity.to_string(),
        "ytd_net_income": statements.income_statement.net_income.to_string(),
        "ledger_balanced": statements.ledger_imbalance.is_zero(),
        "schedule_f": statements.schedule_f,
    });

    Ok(json!({
        "tenant": tenant_slug,
        "company": company.as_str(),
        "as_of": as_of.to_string(),
        "tax_year": as_of.year(),
        "accounting_basis": accounting_basis_label(overview_basis),
        "default_area": default_area_for_profile(tenant_profile),
        "health": health,
        "master_counts": master_counts,
        "coa_accounts_count": accounts_count,
        "pending_proposals": pending_proposals.len(),
        "verified_proposals": verified_proposals_count,
        "coc_blocked_count": coc_blocked_count,
        "md07_exceptions": md07_exceptions,
        "open_planning_exceptions": md07_exceptions,
        "remnant_count": remnant_count,
        "pm_outages": visible_active_outages,
        "credit_card_balance": credit_card_balance.to_string(),
        "checking_cash": statements.checking_balance.to_string(),
        "accounts_receivable": ar_report.total_open_invoices.to_string(),
        "accounts_payable": ap_report.total_open_bills.to_string(),
        "net_income": statements.income_statement.net_income.to_string(),
        "open_invoices": open_invoice_count,
        "open_bills": open_bill_count,
        "proposals": {
            "pending_count": pending_proposals.len(),
            "verified_count": verified_proposals_count,
            "total_count": all_proposals.len(),
            "pending_by_area": pending_by_area,
        },
        "quality": { "coc_blocked_count": coc_blocked_count },
        "mrp": {
            "md07_exceptions": md07_exceptions,
            "open_planning_exceptions": md07_exceptions,
        },
        "inventory": { "remnant_count": remnant_count },
        "maintenance": { "active_breakdowns_count": visible_active_outages },
        "books": books_json,
    }))
}

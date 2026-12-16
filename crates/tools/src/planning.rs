//! Tenant planning tools use the same read-only warehouse and order inputs as the workbench.

use bomcad_copilots::{HydratedTenantMrp, hydrate_live_tenant_mrp};
use bomcad_erp_core::{Authorizer, CompanyCode, Permission, PlantId, calendar::business_date};
use bomcad_mcp::ToolResult;
use bomcad_mrp::{
    MrpOutput, PlannedOrder, build_md07_cockpit, filter_mrp_output_by_plant, run_mrp_v2,
    trace_supply_to_root_demands,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use serde_json::{Map, Value, json};

use crate::books_tools::{opt_str, parse_opt_date, req_str, require_live_tenant_db_read};
use crate::erp::mcp_agent_actor;
use crate::{Out, Tools};

pub(crate) fn read_plan(
    db: &TenantDb,
    company: &CompanyCode,
    plant: Option<&str>,
    day: NaiveDate,
) -> Out<HydratedTenantMrp> {
    Authorizer::check(
        &mcp_agent_actor(),
        Permission::ReadAll,
        company,
        plant.map(PlantId::new).as_ref(),
    )
    .and_then(|_| hydrate_live_tenant_mrp(db, company, plant, day, None))
    .map_err(|error| ToolResult::error(error.to_string(), "Check the tenant, company and plant."))
}

pub(crate) fn run_plan(hydrated: &HydratedTenantMrp, plant_filter: Option<&str>) -> Out<MrpOutput> {
    let raw = run_mrp_v2(&hydrated.mrp_input).map_err(|e| {
        ToolResult::error(
            format!("MRP II explosion failed: {e}"),
            "Check BOM cycles or part master MRP settings.",
        )
    })?;
    if let Some(pl) = plant_filter.map(str::trim).filter(|s| !s.is_empty()) {
        Ok(filter_mrp_output_by_plant(&raw, &PlantId::new(pl)))
    } else {
        Ok(raw)
    }
}

pub(crate) fn mrp_md04(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let plant = opt_str(arguments, "plant");
    let part_filter = opt_str(arguments, "part_id");
    let planning_date = parse_opt_date(arguments, "planning_date")?
        .unwrap_or_else(|| business_date(Utc::now(), None));
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);
    let offset = arguments
        .get("offset")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);

    let hydrated = read_plan(&resolved.db, &resolved.company, plant, planning_date)?;
    let output = run_plan(&hydrated, plant)?;

    let mut md04_lists: Vec<Value> = if !output.md04_by_key.is_empty() {
        output
            .md04_by_key
            .values()
            .filter(|list| {
                part_filter.is_none_or(|pf| list.part_id.as_str().eq_ignore_ascii_case(pf))
            })
            .map(|l| serde_json::to_value(l).unwrap_or(Value::Null))
            .collect()
    } else {
        output
            .md04
            .values()
            .filter(|list| {
                part_filter.is_none_or(|pf| list.part_id.as_str().eq_ignore_ascii_case(pf))
            })
            .map(|l| serde_json::to_value(l).unwrap_or(Value::Null))
            .collect()
    };

    let total_lists = md04_lists.len();
    let paged: Vec<Value> = md04_lists.drain(..).skip(offset).take(limit).collect();

    let planned_orders: Vec<&PlannedOrder> = output
        .planned_orders
        .iter()
        .filter(|po| part_filter.is_none_or(|pf| po.part_id.as_str().eq_ignore_ascii_case(pf)))
        .collect();
    let exceptions: Vec<&_> = output
        .exceptions
        .iter()
        .filter(|ex| part_filter.is_none_or(|pf| ex.part_id.as_str().eq_ignore_ascii_case(pf)))
        .collect();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "plant": plant.unwrap_or(hydrated.default_plant.as_str()),
        "planning_date": planning_date.to_string(),
        "excluded_q_stock_count": hydrated.excluded_q_stock_count,
        "total_lists": total_lists,
        "offset": offset,
        "limit": limit,
        "returned_lists": paged.len(),
        "md04_lists": paged,
        "planned_orders": planned_orders,
        "exceptions": exceptions,
    })))
}

pub(crate) fn mrp_md07(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let plant = opt_str(arguments, "plant");
    let mrp_controller = opt_str(arguments, "mrp_controller");
    let planning_date = parse_opt_date(arguments, "planning_date")?
        .unwrap_or_else(|| business_date(Utc::now(), None));

    let hydrated = read_plan(&resolved.db, &resolved.company, plant, planning_date)?;
    let output = run_plan(&hydrated, plant)?;
    let cockpit = build_md07_cockpit(&output, mrp_controller, plant);
    let triage_records = resolved
        .db
        .list_mrp_exception_triage(&resolved.company)
        .unwrap_or_default();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "plant": plant,
        "mrp_controller": mrp_controller,
        "planning_date": planning_date.to_string(),
        "excluded_q_stock_count": hydrated.excluded_q_stock_count,
        "cockpit": cockpit,
        "triage_records": triage_records,
    })))
}

pub(crate) fn mrp_pegging(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let doc_id = req_str(arguments, "doc_id")?;
    let plant = opt_str(arguments, "plant");
    let planning_date = parse_opt_date(arguments, "planning_date")?
        .unwrap_or_else(|| business_date(Utc::now(), None));

    let hydrated = read_plan(&resolved.db, &resolved.company, plant, planning_date)?;
    let output = run_plan(&hydrated, plant)?;
    let chains = trace_supply_to_root_demands(&output, doc_id);

    let direct_pegging_links: Vec<&_> = output
        .pegging_links
        .iter()
        .filter(|l| {
            l.planned_order_id == doc_id
                || l.root_demand_id == doc_id
                || l.part_id.as_str().eq_ignore_ascii_case(doc_id)
        })
        .collect();
    let supply_pegging_links: Vec<&_> = output
        .supply_pegging_links
        .iter()
        .filter(|l| {
            l.supply_doc_id == doc_id
                || l.root_demand_id == doc_id
                || l.part_id.as_str().eq_ignore_ascii_case(doc_id)
        })
        .collect();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "planning_date": planning_date.to_string(),
        "doc_id": doc_id,
        "chain_count": chains.len(),
        "root_peg_chains": chains,
        "direct_pegging_links": direct_pegging_links,
        "supply_pegging_links": supply_pegging_links,
    })))
}

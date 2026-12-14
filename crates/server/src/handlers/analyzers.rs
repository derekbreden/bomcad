use bomcad_copilots::{
    InvoiceMatchAnalyzerInput, SapAuditAnalyzerInput, ShortageAnalyzerInput,
    run_invoice_match_analyzer, run_sap_audit_analyzer, run_shortage_analyzer,
};
use bomcad_erp_core::Permission;
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody};
use crate::schema::{ApiSchema, SchemaRegistry, object_schema};

pub const PERMS_RUN_SIMULATION: &[Permission] = &[Permission::RunSimulation];

impl ApiSchema for ShortageAnalyzerInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ShortageAnalyzerInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("rush_part_id", String::schema(r), false),
                ("rush_qty", JsonValue::schema(r), false),
                ("rush_due_date", String::schema(r), false),
                ("lead_time_delta_days", u32::schema(r), false),
                ("substitute_candidates", JsonValue::schema(r), false),
                ("expedite_quotes", JsonValue::schema(r), false),
                ("stage_proposals", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for InvoiceMatchAnalyzerInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("InvoiceMatchAnalyzerInput", |r| {
            object_schema(vec![
                ("format", String::schema(r), false),
                ("payload", String::schema(r), false),
                ("invoice_text", String::schema(r), false),
                ("content_base64", String::schema(r), false),
                ("filename", String::schema(r), false),
                ("mime_type", String::schema(r), false),
                ("invoice_json", JsonValue::schema(r), false),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("po_id_hint", String::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("price_tolerance_pct", JsonValue::schema(r), false),
                ("qty_tolerance_pct", JsonValue::schema(r), false),
                ("stage_proposals", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SapAuditAnalyzerInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SapAuditAnalyzerInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("snapshot_id", String::schema(r), false),
                ("as_of", String::schema(r), false),
                ("s4_extract", JsonValue::schema(r), false),
                ("b1_extracts", JsonValue::schema(r), false),
                ("stage_proposals", bool::schema(r), false),
            ])
        })
    }
}

pub async fn analyze_shortage(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<ShortageAnalyzerInput>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let out = run_shortage_analyzer(
        &ctx.db,
        ctx.actor(),
        ctx.tenant(),
        &tenant_dir,
        ctx.workspace_root(),
        req,
    )?;

    if !out.staged_proposal_ids.is_empty() {
        ctx.publish_event(json!({
            "kind": "analyzer.shortage.proposals_staged",
            "company": out.company.as_str(),
            "plant": out.plant.as_str(),
            "staged_count": out.staged_proposal_ids.len(),
            "proposal_ids": out.staged_proposal_ids,
            "actor": ctx.actor().id,
        }));
    }

    Ok(ApiOk::ok(json!({
        "analyzer": out.analyzer,
        "scope_all_plants": out.scope_all_plants,
        "aps_enabled": out.aps_enabled,
        "excluded_project_q_stock_positions": out.excluded_project_q_stock_positions,
        "report": out.report,
    }))
    .with_tenant(ctx.tenant()))
}

pub async fn analyze_invoice_match(
    ctx: TenantContext,
    JsonBody(req): JsonBody<InvoiceMatchAnalyzerInput>,
) -> ApiResult<JsonValue> {
    let out = run_invoice_match_analyzer(&ctx.db, ctx.actor(), ctx.tenant(), req)?;

    if !out.staged_proposals.is_empty() {
        let ids: Vec<&str> = out.staged_proposals.iter().map(|p| p.id.as_str()).collect();
        ctx.publish_event(json!({
            "kind": "analyzer.invoice_match.proposals_staged",
            "company": out.company.as_str(),
            "staged_count": ids.len(),
            "proposal_ids": ids,
            "actor": ctx.actor().id,
        }));
    }

    let body = serde_json::to_value(out).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

pub async fn analyze_sap_audit(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<SapAuditAnalyzerInput>,
) -> ApiResult<JsonValue> {
    let out = run_sap_audit_analyzer(&ctx.db, ctx.actor(), ctx.tenant(), req)?;

    if !out.staged_proposals.is_empty() {
        let ids: Vec<&str> = out.staged_proposals.iter().map(|p| p.id.as_str()).collect();
        ctx.publish_event(json!({
            "kind": "analyzer.sap_audit.proposals_staged",
            "company": out.company.as_str(),
            "snapshot_id": out.snapshot_id,
            "staged_count": ids.len(),
            "proposal_ids": ids,
            "actor": ctx.actor().id,
        }));
    }

    let body = serde_json::to_value(out).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

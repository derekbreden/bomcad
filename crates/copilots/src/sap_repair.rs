//! Copilot 3 — SAP S/4HANA + Business One Dirty-Data Repair Copilot.
//!
//! Analyzes a live [`ShadowMigrationReport`] (`bomcad_sap_bridge::FederationAuditReport`) and its
//! [`SapLandscapeSnapshot`], synthesizes structured, executable repair proposals into
//! [`ApprovalQueue`] across all actionable anomaly categories:
//! - UoM standardization (`ProposalAction::FixSapUom`)
//! - Circular BOM cycle break (`ProposalAction::BreakSapBomCycle`)
//! - B1 <-> S/4 intercompany transfer-price alignment (`ProposalAction::AlignIntercompanyPrice`)
//! - Missing intercompany counterparty SO / PO creation (`ProposalAction::CreateCounterpartyOrder`)
//! - Blind regional B1 ATP Cross-Plant Rescue STO (`ProposalAction::RescueB1Stockout`)
//!
//! [`apply_approved_repairs`] applies ONLY human-approved (or executed) repair proposals to a
//! cloned [`SapLandscapeSnapshot`] and re-runs real [`bomcad_sap_bridge::federate_and_audit`] to
//! prove exact anomaly count reduction.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, ErpResult, EventStore, InMemoryEventStore, Money,
    PartId, Permission, PlantId, Qty, Role, Unit,
};
use bomcad_sap_bridge::{
    AcdocaRow, AnomalySeverity, B1Extract, FederationAuditReport, Itt1Row, Jdt1Row, Mb51Row,
    OcrdRow, OignRow, OitwRow, OjdtRow, OporRow, Por1Row, SapLandscapeSnapshot, ShadowAnomaly,
    ShadowAuditResult, VbakRow, VbapRow, federate_and_audit, normalize_company_code,
    run_shadow_audit,
};

use crate::queue::{
    ApprovalProposal, ApprovalQueue, CopilotKind, CounterpartyOrderLineSpec, IntercompanyAlignSide,
    ProposalAction, ProposalRequest, ProposalSeverity, ProposalStatus, SapTargetSystem,
    action_payload_accessible_to_actor,
};

/// Canonical alias matching the architecture contract naming for SAP shadow-migration audit reports.
pub type ShadowMigrationReport = FederationAuditReport;

/// Summary returned by [`run_sap_repair_copilot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapRepairCopilotReport {
    pub snapshot_id: String,
    pub total_anomalies_scanned: usize,
    pub actionable_proposals_enqueued: usize,
    pub proposals: Vec<ApprovalProposal>,
}

/// Before/after verification proof returned by [`apply_approved_repairs`].
#[derive(Debug, Clone)]
pub struct SapRepairVerification {
    pub repaired_snapshot: SapLandscapeSnapshot,
    pub before_audit: ShadowAuditResult,
    pub after_report: FederationAuditReport,
    pub applied_proposal_ids: Vec<String>,
    pub anomalies_before: usize,
    pub anomalies_after: usize,
    pub anomalies_eliminated: usize,
    pub eliminated_anomaly_codes: Vec<String>,
}

/// Analyzes a live [`ShadowMigrationReport`] + [`SapLandscapeSnapshot`] and enqueues structured
/// executable repair proposals into `queue` (always in `PendingApproval` awaiting human sign-off).
pub fn run_sap_repair_copilot(
    report: &ShadowMigrationReport,
    snapshot: &SapLandscapeSnapshot,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<SapRepairCopilotReport> {
    run_sap_repair_from_anomalies(&report.anomalies, snapshot, queue, store, actor)
}

/// Filters a single [`ShadowAnomaly`] strictly to `actor`'s authorized companies/plants,
/// stripping any unauthorized donor legs from `ATP-BLIND-B1-STOCKOUT` rescue plans (and omitting
/// the anomaly completely if no authorized rescue legs remain).
fn scope_anomaly_for_actor(anomaly: &ShadowAnomaly, actor: &Actor) -> Option<ShadowAnomaly> {
    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    if !is_scoped {
        return Some(anomaly.clone());
    }

    if anomaly.code == "ATP-BLIND-B1-STOCKOUT" {
        let plan = anomaly.rescue_plan.as_ref()?;
        if !actor.can_access_scope(&plan.b1_entity, Some(&plan.b1_plant)) {
            return None;
        }
        let kept_legs: Vec<_> = plan
            .legs
            .iter()
            .filter(|leg| {
                actor.can_access_scope(&leg.from_company, Some(&leg.from_plant))
                    && actor.can_access_scope(&leg.to_company, Some(&leg.to_plant))
            })
            .cloned()
            .collect();
        if kept_legs.is_empty() {
            return None;
        }
        let mut sanitized = anomaly.clone();
        sanitized
            .entities
            .retain(|co| actor.can_access_scope(co, None));
        if let Some(ref mut rp) = sanitized.rescue_plan {
            rp.rescued_qty = kept_legs
                .iter()
                .fold(Decimal::ZERO, |acc, leg| acc.saturating_add(leg.transfer_qty));
            rp.legs = kept_legs;
        }
        return Some(sanitized);
    }

    if anomaly.entities.is_empty()
        || !anomaly
            .entities
            .iter()
            .all(|co| actor.can_access_scope(co, None))
    {
        return None;
    }

    Some(anomaly.clone())
}

/// Analyzes raw [`ShadowAnomaly`] findings (from either `FederationAuditReport` or `ShadowAuditResult`)
/// against `snapshot` and enqueues repair proposals into `queue`.
///
/// Strictly filters anomalies, rescue transfer legs, and synthesized proposals to `actor`'s
/// authorized company/plant scope BEFORE mutating `EventStore` so scoped actors neither leak
/// unauthorized foreign stock nor trigger partial writes followed by 403 aborts.
pub fn run_sap_repair_from_anomalies(
    anomalies: &[ShadowAnomaly],
    snapshot: &SapLandscapeSnapshot,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<SapRepairCopilotReport> {
    if !actor.has_permission(Permission::WriteDraft) {
        let denied_co = actor
            .allowed_companies
            .first()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "ALL".to_string());
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: Permission::WriteDraft.to_string(),
            company: denied_co,
        });
    }

    let scoped_anomalies: Vec<ShadowAnomaly> = anomalies
        .iter()
        .filter_map(|a| scope_anomaly_for_actor(a, actor))
        .collect();

    // Synthesize and scope-verify ALL candidate proposals BEFORE persisting any event to `store`.
    let mut ready_requests: Vec<ProposalRequest> = Vec::new();
    let mut seen_keys: BTreeMap<String, ()> = BTreeMap::new();

    for anomaly in &scoped_anomalies {
        let maybe_req = match anomaly.code.as_str() {
            "MD-INVALID-UOM" | "MD-INVALID-WEIGHT-UOM" | "MD-UOM-DIM-MISMATCH" => {
                synthesize_uom_fix(anomaly, snapshot)
            }
            "BOM-CYCLE" => synthesize_bom_cycle_break(anomaly, snapshot),
            "IC-PRICE-MISMATCH" => synthesize_ic_price_alignment(anomaly, snapshot),
            "IC-MISSING-COUNTERPARTY" => synthesize_counterparty_order(anomaly, snapshot),
            "ATP-BLIND-B1-STOCKOUT" => synthesize_b1_rescue_sto(anomaly),
            _ => None,
        };

        if let Some((dedup_key, req)) = maybe_req {
            if !action_payload_accessible_to_actor(
                actor,
                &req.company,
                req.plant.as_ref(),
                &req.action_payload,
            ) {
                continue;
            }
            if seen_keys.insert(dedup_key, ()).is_some() {
                continue;
            }
            ready_requests.push(req);
        }
    }

    let mut proposals = Vec::with_capacity(ready_requests.len());
    for req in ready_requests {
        let prop = queue.propose(store, actor, req)?;
        proposals.push(prop);
    }

    Ok(SapRepairCopilotReport {
        snapshot_id: snapshot.snapshot_id.clone(),
        total_anomalies_scanned: scoped_anomalies.len(),
        actionable_proposals_enqueued: proposals.len(),
        proposals,
    })
}

/// Applies human-approved SAP repair proposals cleanly to a cloned [`SapLandscapeSnapshot`]
/// and re-runs real [`bomcad_sap_bridge::federate_and_audit`] to prove exact anomaly reduction.
///
/// Strictly refuses any proposal still in `PendingApproval` or `Rejected` status!
pub fn apply_approved_repairs(
    snapshot: &SapLandscapeSnapshot,
    approved_proposals: &[ApprovalProposal],
) -> ErpResult<SapRepairVerification> {
    for prop in approved_proposals {
        if !matches!(
            prop.status,
            ProposalStatus::Approved | ProposalStatus::Executed
        ) {
            return Err(ErpError::Validation(format!(
                "refusing to apply unapproved SAP repair proposal '{}' (status {:?}); human approval is required",
                prop.id, prop.status
            )));
        }
    }

    let before_audit = run_shadow_audit(snapshot);
    let mut repaired = snapshot.clone();
    let mut applied_ids = Vec::new();

    for prop in approved_proposals {
        let applied = match &prop.action_payload {
            ProposalAction::FixSapUom {
                target_system,
                company,
                table,
                part_id,
                field,
                standardized_uom,
                parent_part,
                bom_id,
                ..
            } => apply_fix_sap_uom(
                &mut repaired,
                *target_system,
                company,
                table,
                part_id,
                field,
                standardized_uom,
                parent_part.as_deref(),
                bom_id.as_deref(),
            ),
            ProposalAction::BreakSapBomCycle {
                target_system,
                company,
                plant,
                edge_parent,
                edge_child,
                bom_id,
                ..
            } => apply_break_bom_cycle(
                &mut repaired,
                *target_system,
                company,
                plant.as_ref(),
                edge_parent,
                edge_child,
                bom_id.as_deref(),
            ),
            ProposalAction::AlignIntercompanyPrice {
                b1_company,
                b1_po_doc_num,
                s4_company,
                s4_so_vbeln,
                part_id,
                b1_item_code,
                target_unit_price,
                align_side,
                ..
            } => apply_align_ic_price(
                &mut repaired,
                b1_company,
                b1_po_doc_num,
                s4_company,
                s4_so_vbeln,
                part_id,
                b1_item_code,
                *target_unit_price,
                *align_side,
            ),
            ProposalAction::CreateCounterpartyOrder {
                source_company,
                source_doc_num,
                target_system,
                target_company,
                target_plant,
                counterparty_doc_num,
                partner_code,
                currency,
                doc_date,
                due_date,
                lines,
                ..
            } => apply_create_counterparty_order(
                &mut repaired,
                source_company,
                source_doc_num,
                *target_system,
                target_company,
                target_plant.as_ref(),
                counterparty_doc_num,
                partner_code,
                *currency,
                *doc_date,
                *due_date,
                lines,
            ),
            ProposalAction::RescueB1Stockout {
                b1_company,
                b1_doc_num,
                b1_item_code,
                legs,
                ..
            } => apply_rescue_b1_stockout(&mut repaired, b1_company, b1_doc_num, b1_item_code, legs),
            _ => false,
        };
        if applied {
            applied_ids.push(prop.id.clone());
        }
    }

    let verify_store = InMemoryEventStore::new();
    let after_report = federate_and_audit(&repaired, &verify_store)
        .map_err(|e| ErpError::Validation(format!("post-repair SAP federation failed: {e}")))?;

    let anomalies_before = before_audit.summary.total_anomalies;
    let anomalies_after = after_report.summary.total_anomalies;
    let anomalies_eliminated = anomalies_before.saturating_sub(anomalies_after);
    let eliminated_anomaly_codes =
        diff_eliminated_codes(&before_audit.anomalies, &after_report.anomalies);

    Ok(SapRepairVerification {
        repaired_snapshot: repaired,
        before_audit,
        after_report,
        applied_proposal_ids: applied_ids,
        anomalies_before,
        anomalies_after,
        anomalies_eliminated,
        eliminated_anomaly_codes,
    })
}

/// Executes one or more `Approved` SAP repair proposals through [`ApprovalQueue::execute`]
/// (emitting canonical `sap.*` / `sto.created` domain mutation events into `store`) AND applies
/// them onto a cloned [`SapLandscapeSnapshot`] via [`apply_approved_repairs`], returning both
/// the executed proposals and the verified before/after shadow-audit proof.
pub fn execute_and_apply_sap_repairs(
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
    proposal_ids: &[String],
    snapshot: &SapLandscapeSnapshot,
) -> ErpResult<(Vec<ApprovalProposal>, SapRepairVerification)> {
    let mut executed = Vec::with_capacity(proposal_ids.len());
    for id in proposal_ids {
        executed.push(queue.execute(store, id, actor)?);
    }
    let verification = apply_approved_repairs(snapshot, &executed)?;
    Ok((executed, verification))
}

fn map_severity(sev: AnomalySeverity) -> ProposalSeverity {
    match sev {
        AnomalySeverity::Critical => ProposalSeverity::Critical,
        AnomalySeverity::Error => ProposalSeverity::High,
        AnomalySeverity::Warning => ProposalSeverity::Warning,
    }
}

fn default_company(anomaly: &ShadowAnomaly, snapshot: &SapLandscapeSnapshot) -> CompanyCode {
    if let Some(co) = anomaly.entities.first() {
        return co.clone();
    }
    if let Some(s4) = snapshot.s4_extracts.first()
        && let Some(co) = s4.companies.keys().next()
    {
        return co.clone();
    }
    if let Some(b1) = snapshot.b1_extracts.first() {
        return b1.company_code.clone();
    }
    CompanyCode::new("CORP")
}

fn infer_valid_uom(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "KG" | "KGS" | "KILO" | "KILOS" | "KILOGRAM" | "KILOGRAMS" => "KG",
        "G" | "GM" | "GRAM" | "GRAMS" => "G",
        "LB" | "LBS" | "POUND" | "POUNDS" => "LB",
        "M" | "MTR" | "METER" | "METERS" | "METRE" | "METRES" => "M",
        "MM" | "MILLIMETER" | "MILLIMETERS" => "MM",
        "CM" | "CENTIMETER" => "CM",
        "FT" | "FEET" | "FOOT" => "FT",
        "IN" | "INCH" | "INCHES" => "IN",
        "L" | "LTR" | "LITER" | "LITERS" | "LITRE" => "L",
        "ML" => "ML",
        "ROLL" | "ROLLS" | "SPOOL" | "SPOOLS" => "EA",
        _ => "EA",
    }
}

fn lookup_s4_mara_uom(snapshot: &SapLandscapeSnapshot, matnr: &str) -> Option<String> {
    for s4 in &snapshot.s4_extracts {
        for m in &s4.mara {
            if m.matnr.trim() == matnr && Unit::parse(&m.meins).is_ok() {
                return Some(m.meins.trim().to_string());
            }
        }
    }
    None
}

// ============================================================================
// Synthesis Helpers
// ============================================================================

fn synthesize_uom_fix(
    anomaly: &ShadowAnomaly,
    snapshot: &SapLandscapeSnapshot,
) -> Option<(String, ProposalRequest)> {
    let rec = anomaly.record_id.as_str();
    let company = default_company(anomaly, snapshot);

    if let Some(matnr) = rec.strip_prefix("MARA:") {
        let is_weight = anomaly.code == "MD-INVALID-WEIGHT-UOM";
        let (field, invalid_uom, standardized_uom) = if is_weight {
            let cur = snapshot
                .s4_extracts
                .iter()
                .flat_map(|s| s.mara.iter())
                .find(|m| m.matnr.trim() == matnr)
                .map(|m| m.gewei.clone())
                .unwrap_or_default();
            ("GEWEI".to_string(), cur, "KG".to_string())
        } else {
            let cur = snapshot
                .s4_extracts
                .iter()
                .flat_map(|s| s.mara.iter())
                .find(|m| m.matnr.trim() == matnr)
                .map(|m| m.meins.clone())
                .unwrap_or_default();
            let std_uom = infer_valid_uom(&cur).to_string();
            ("MEINS".to_string(), cur, std_uom)
        };

        let key = format!("uom:S4:MARA:{matnr}:{field}");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: company.clone(),
            plant: None,
            title: format!("Standardize S/4 MARA-{field} on {matnr} -> {standardized_uom}"),
            summary: format!(
                "Replace invalid S/4 MARA.{field} '{invalid_uom}' on material '{matnr}' with ISO/UN-CEFACT unit '{standardized_uom}'."
            ),
            severity: map_severity(anomaly.severity),
            required_human_roles: vec![Role::Engineer, Role::Admin],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "target_system": "s4_hana",
                "table": "MARA",
                "field": field,
                "invalid_uom": invalid_uom,
                "standardized_uom": standardized_uom,
            }),
            action_payload: ProposalAction::FixSapUom {
                target_system: SapTargetSystem::S4Hana,
                company,
                table: "MARA".to_string(),
                record_key: rec.to_string(),
                part_id: matnr.to_string(),
                field,
                invalid_uom,
                standardized_uom,
                parent_part: None,
                bom_id: None,
            },
        };
        return Some((key, req));
    }

    if let Some(rest) = rec.strip_prefix("STPO:") {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() >= 3 {
            let (stlnr, parent, child) = (parts[0], parts[1], parts[2]);
            let cur = snapshot
                .s4_extracts
                .iter()
                .flat_map(|s| s.stpo.iter())
                .find(|r| {
                    r.stlnr.trim() == stlnr && r.matnr.trim() == parent && r.idnrk.trim() == child
                })
                .map(|r| r.meins.clone())
                .unwrap_or_default();
            let std_uom = lookup_s4_mara_uom(snapshot, child)
                .unwrap_or_else(|| infer_valid_uom(&cur).to_string());
            let key = format!("uom:S4:STPO:{stlnr}:{parent}:{child}");
            let req = ProposalRequest {
                id: None,
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: company.clone(),
                plant: None,
                title: format!("Align S/4 STPO UoM on BOM {stlnr} ({child}) -> {std_uom}"),
                summary: format!(
                    "Standardize S/4 STPO-MEINS for BOM '{stlnr}' line '{parent} -> {child}' from '{cur}' to '{std_uom}'."
                ),
                severity: map_severity(anomaly.severity),
                required_human_roles: vec![Role::Engineer, Role::Admin],
                evidence: serde_json::json!({
                    "anomaly": anomaly,
                    "target_system": "s4_hana",
                    "table": "STPO",
                    "bom_id": stlnr,
                    "parent_part": parent,
                    "part_id": child,
                    "standardized_uom": std_uom,
                }),
                action_payload: ProposalAction::FixSapUom {
                    target_system: SapTargetSystem::S4Hana,
                    company,
                    table: "STPO".to_string(),
                    record_key: rec.to_string(),
                    part_id: child.to_string(),
                    field: "MEINS".to_string(),
                    invalid_uom: cur,
                    standardized_uom: std_uom,
                    parent_part: Some(parent.to_string()),
                    bom_id: Some(stlnr.to_string()),
                },
            };
            return Some((key, req));
        }
    }

    if let Some(rest) = rec.strip_prefix("XREF:") {
        // Format: "XREF:{b1_co}:{code}->{linked_matnr}"
        let (b1_co_str, mapping) = rest.split_once(':')?;
        let (b1_code, linked_matnr) = mapping.split_once("->")?;
        let b1_co = CompanyCode::new(b1_co_str);
        let b1_extract = snapshot
            .b1_extracts
            .iter()
            .find(|b| b.company_code == b1_co)?;
        let cur = b1_extract
            .oitm
            .iter()
            .find(|i| i.item_code.trim() == b1_code)
            .map(|i| i.invntry_uom.clone())
            .unwrap_or_default();
        let std_uom = lookup_s4_mara_uom(snapshot, linked_matnr)
            .unwrap_or_else(|| "EA".to_string());
        let key = format!("uom:B1:OITM:{b1_co}:{b1_code}:InvntryUom");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: b1_co.clone(),
            plant: Some(b1_extract.plant_id.clone()),
            title: format!(
                "Align B1 {} OITM '{}' UoM '{}' -> '{}' (matches S/4 '{}')",
                b1_co, b1_code, cur, std_uom, linked_matnr
            ),
            summary: format!(
                "Standardize regional B1 {} OITM.InvntryUom for '{}' from '{}' to '{}' matching corporate S/4 MARA '{}'.",
                b1_co, b1_code, cur, std_uom, linked_matnr
            ),
            severity: map_severity(anomaly.severity),
            required_human_roles: vec![Role::Engineer, Role::Admin],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "target_system": "business_one",
                "table": "OITM",
                "b1_company": b1_co,
                "b1_item_code": b1_code,
                "linked_s4_matnr": linked_matnr,
                "invalid_uom": cur,
                "standardized_uom": std_uom,
            }),
            action_payload: ProposalAction::FixSapUom {
                target_system: SapTargetSystem::BusinessOne,
                company: b1_co,
                table: "OITM".to_string(),
                record_key: rec.to_string(),
                part_id: b1_code.to_string(),
                field: "InvntryUom".to_string(),
                invalid_uom: cur,
                standardized_uom: std_uom,
                parent_part: None,
                bom_id: None,
            },
        };
        return Some((key, req));
    }

    if let Some(rest) = rec.strip_prefix("OITM:") {
        let (b1_co_str, b1_code) = rest.split_once(':')?;
        let b1_co = CompanyCode::new(b1_co_str);
        let b1_extract = snapshot
            .b1_extracts
            .iter()
            .find(|b| b.company_code == b1_co)?;
        let item = b1_extract
            .oitm
            .iter()
            .find(|i| i.item_code.trim() == b1_code)?;
        let is_buy_field = anomaly.description.contains("BuyUnitMsr");
        let (field, invalid_uom, std_uom) = if is_buy_field {
            let target = if Unit::parse(&item.invntry_uom).is_ok() {
                item.invntry_uom.trim().to_string()
            } else {
                infer_valid_uom(&item.buy_unit_msr).to_string()
            };
            ("BuyUnitMsr".to_string(), item.buy_unit_msr.clone(), target)
        } else {
            let target = (!item.u_corp_matnr.trim().is_empty())
                .then(|| lookup_s4_mara_uom(snapshot, item.u_corp_matnr.trim()))
                .flatten()
                .unwrap_or_else(|| infer_valid_uom(&item.invntry_uom).to_string());
            ("InvntryUom".to_string(), item.invntry_uom.clone(), target)
        };
        let key = format!("uom:B1:OITM:{b1_co}:{b1_code}:{field}");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: b1_co.clone(),
            plant: Some(b1_extract.plant_id.clone()),
            title: format!("Standardize B1 {b1_co} OITM.{field} on '{b1_code}' -> '{std_uom}'"),
            summary: format!(
                "Repair B1 {b1_co} OITM.{field} on '{b1_code}' from '{invalid_uom}' to '{std_uom}'."
            ),
            severity: map_severity(anomaly.severity),
            required_human_roles: vec![Role::Engineer, Role::Admin],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "target_system": "business_one",
                "table": "OITM",
                "field": field,
                "invalid_uom": invalid_uom,
                "standardized_uom": std_uom,
            }),
            action_payload: ProposalAction::FixSapUom {
                target_system: SapTargetSystem::BusinessOne,
                company: b1_co,
                table: "OITM".to_string(),
                record_key: rec.to_string(),
                part_id: b1_code.to_string(),
                field,
                invalid_uom,
                standardized_uom: std_uom,
                parent_part: None,
                bom_id: None,
            },
        };
        return Some((key, req));
    }

    None
}

fn build_b1_sku_to_corp(b1: &B1Extract) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for item in &b1.oitm {
        let local = item.item_code.trim().to_string();
        let corp = item.u_corp_matnr.trim();
        let target = if corp.is_empty() {
            local.clone()
        } else {
            corp.to_string()
        };
        map.entry(local).or_insert(target);
    }
    map
}

fn b1_itt1_edge_matches(
    row: &Itt1Row,
    edge_parent: &str,
    edge_child: &str,
    sku_to_corp: &BTreeMap<String, String>,
) -> bool {
    let target_parent = edge_parent.trim();
    let target_child = edge_child.trim();
    let father = row.father.trim();
    let code = row.code.trim();
    let canon_father = sku_to_corp
        .get(father)
        .map(String::as_str)
        .unwrap_or(father);
    let canon_code = sku_to_corp
        .get(code)
        .map(String::as_str)
        .unwrap_or(code);
    let parent_match = father == target_parent || canon_father == target_parent;
    let child_match = code == target_child || canon_code == target_child;
    parent_match && child_match
}

fn parse_cycle_path(description: &str) -> Option<Vec<String>> {
    let tail = description.rsplit_once(": ")?.1.trim();
    let nodes: Vec<String> = tail
        .split("->")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if nodes.len() >= 2 { Some(nodes) } else { None }
}

fn synthesize_bom_cycle_break(
    anomaly: &ShadowAnomaly,
    snapshot: &SapLandscapeSnapshot,
) -> Option<(String, ProposalRequest)> {
    let cycle = parse_cycle_path(&anomaly.description)?;
    let edge_parent = cycle[cycle.len() - 2].clone();
    let edge_child = cycle[cycle.len() - 1].clone();
    let company = default_company(anomaly, snapshot);

    if let Some(rest) = anomaly.record_id.strip_prefix("STPO:") {
        let plant_str = rest.split(':').next().unwrap_or("");
        let plant = if plant_str.is_empty() || plant_str == "GLOBAL" {
            None
        } else {
            Some(PlantId::new(plant_str))
        };
        let bom_id = snapshot
            .s4_extracts
            .iter()
            .flat_map(|s| s.stpo.iter())
            .find(|r| {
                r.matnr.trim() == edge_parent
                    && r.idnrk.trim() == edge_child
                    && plant
                        .as_ref()
                        .is_none_or(|p| r.werks.trim().is_empty() || r.werks.trim() == p.as_str())
            })
            .map(|r| r.stlnr.clone());

        let key = format!(
            "cycle:S4:{}:{edge_parent}->{edge_child}",
            plant.as_ref().map(|p| p.as_str()).unwrap_or("GLOBAL")
        );
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: company.clone(),
            plant: plant.clone(),
            title: format!("Break S/4 BOM Cycle: remove {edge_parent} -> {edge_child}"),
            summary: format!(
                "Remove cyclic back-edge '{edge_parent} -> {edge_child}' from S/4 STPO to break circular dependency ({}).",
                cycle.join(" -> ")
            ),
            severity: ProposalSeverity::Critical,
            required_human_roles: vec![Role::Engineer, Role::Planner],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "target_system": "s4_hana",
                "cycle_path": &cycle,
                "edge_to_remove": { "parent": &edge_parent, "child": &edge_child },
                "bom_id": &bom_id,
            }),
            action_payload: ProposalAction::BreakSapBomCycle {
                target_system: SapTargetSystem::S4Hana,
                company,
                plant,
                cycle_path: cycle,
                edge_parent,
                edge_child,
                bom_id,
            },
        };
        return Some((key, req));
    }

    if let Some(rest) = anomaly.record_id.strip_prefix("ITT1:") {
        let b1_co_str = rest.split(':').next().unwrap_or("");
        let b1_co = CompanyCode::new(b1_co_str);
        let b1 = snapshot.b1_extracts.iter().find(|b| {
            normalize_company_code(b.company_code.as_str())
                == normalize_company_code(b1_co.as_str())
        });
        let plant = b1.map(|b| b.plant_id.clone());
        let matched_itt1_edges: Vec<serde_json::Value> = b1
            .map(|b| {
                let sku_to_corp = build_b1_sku_to_corp(b);
                b.itt1
                    .iter()
                    .filter(|row| {
                        b1_itt1_edge_matches(row, &edge_parent, &edge_child, &sku_to_corp)
                    })
                    .map(|row| {
                        serde_json::json!({
                            "father": row.father.trim(),
                            "code": row.code.trim(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let key = format!("cycle:B1:{b1_co}:{edge_parent}->{edge_child}");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: b1_co.clone(),
            plant: plant.clone(),
            title: format!("Break B1 {b1_co} BOM Cycle: remove {edge_parent} -> {edge_child}"),
            summary: format!(
                "Remove cyclic back-edge '{edge_parent} -> {edge_child}' from B1 {b1_co} ITT1 ({}).",
                cycle.join(" -> ")
            ),
            severity: ProposalSeverity::Critical,
            required_human_roles: vec![Role::Engineer, Role::Planner],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "target_system": "business_one",
                "cycle_path": &cycle,
                "edge_to_remove": { "parent": &edge_parent, "child": &edge_child },
                "matched_itt1_edges": matched_itt1_edges,
            }),
            action_payload: ProposalAction::BreakSapBomCycle {
                target_system: SapTargetSystem::BusinessOne,
                company: b1_co,
                plant,
                cycle_path: cycle,
                edge_parent,
                edge_child,
                bom_id: None,
            },
        };
        return Some((key, req));
    }

    None
}

fn synthesize_ic_price_alignment(
    anomaly: &ShadowAnomaly,
    snapshot: &SapLandscapeSnapshot,
) -> Option<(String, ProposalRequest)> {
    // record_id format: "IC:{b1_co}:OPOR:{doc_num}<->{s4_co}:VBAK:{vbeln}:{part}:PRICE"
    let body = anomaly.record_id.strip_prefix("IC:")?;
    let (left, right) = body.split_once("<->")?;
    let (b1_co_str, b1_doc_num) = left.split_once(":OPOR:")?;
    let right_no_price = right.strip_suffix(":PRICE")?;
    let (s4_co_str, s4_tail) = right_no_price.split_once(":VBAK:")?;
    let (s4_vbeln, part_id) = s4_tail.split_once(':')?;

    let b1_co = CompanyCode::new(b1_co_str);
    let s4_co = CompanyCode::new(s4_co_str);

    let b1 = snapshot
        .b1_extracts
        .iter()
        .find(|b| normalize_company_code(b.company_code.as_str()) == normalize_company_code(b1_co_str))?;
    let po = b1.opor.iter().find(|p| p.doc_num.trim() == b1_doc_num)?;
    let b1_ccy = Currency::new(&po.doc_cur).ok()?;

    let mut b1_item_code = part_id.to_string();
    let mut b1_qty = Decimal::ZERO;
    let mut b1_ext = Decimal::ZERO;
    for l in b1.por1.iter().filter(|l| l.doc_entry == po.doc_entry) {
        let corp = b1
            .oitm
            .iter()
            .find(|i| i.item_code.trim() == l.item_code.trim())
            .map(|i| {
                if i.u_corp_matnr.trim().is_empty() {
                    i.item_code.trim()
                } else {
                    i.u_corp_matnr.trim()
                }
            })
            .unwrap_or_else(|| l.item_code.trim());
        if corp == part_id {
            b1_item_code = l.item_code.trim().to_string();
            b1_qty = b1_qty.checked_add(l.quantity)?;
            let line_ext = l.quantity.checked_mul(l.price)?;
            b1_ext = b1_ext.checked_add(line_ext)?;
        }
    }
    if b1_qty <= Decimal::ZERO {
        return None;
    }
    let current_b1_unit_price = b1_ext.checked_div(b1_qty)?.round_dp(4);

    // Find S/4 counterparty SO line to read authoritative corporate transfer price.
    let (s4_hdr, s4_lines): (&VbakRow, Vec<&VbapRow>) = snapshot
        .s4_extracts
        .iter()
        .find_map(|s4| {
            let hdr = s4.vbak.iter().find(|h| h.vbeln.trim() == s4_vbeln)?;
            let lines: Vec<&VbapRow> = s4
                .vbap
                .iter()
                .filter(|l| l.vbeln.trim() == s4_vbeln && l.matnr.trim() == part_id)
                .collect();
            Some((hdr, lines))
        })?;
    let s4_ccy = Currency::new(&s4_hdr.waerk).ok()?;
    let s4_qty = s4_lines
        .iter()
        .try_fold(Decimal::ZERO, |acc, l| acc.checked_add(l.kwmeng))?;
    let s4_ext = s4_lines
        .iter()
        .try_fold(Decimal::ZERO, |acc, l| acc.checked_add(l.netwr))?;
    if s4_qty <= Decimal::ZERO {
        return None;
    }
    let s4_unit_price = s4_ext.checked_div(s4_qty)?.round_dp(4);

    let target_b1_unit_price = if b1_ccy == s4_ccy {
        s4_unit_price
    } else {
        let rate_b1_to_s4 = snapshot.fx_table.rate(b1_ccy, s4_ccy, po.doc_date).ok()?;
        if rate_b1_to_s4.is_zero() {
            return None;
        }
        s4_unit_price.checked_div(rate_b1_to_s4)?.round_dp(4)
    };

    let key = format!("ic-price:{b1_co}:{b1_doc_num}:{s4_vbeln}:{part_id}");
    let req = ProposalRequest {
        id: None,
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: b1_co.clone(),
        plant: Some(b1.plant_id.clone()),
        title: format!(
            "Align Intercompany Transfer Price: {b1_co} PO {b1_doc_num} <-> {s4_co} SO {s4_vbeln} ({part_id})"
        ),
        summary: format!(
            "Align B1 {b1_co} OPOR '{b1_doc_num}' line '{b1_item_code}' ({part_id}) unit price from {current_b1_unit_price} {b1_ccy} to {target_b1_unit_price} {b1_ccy} matching corporate S/4 {s4_co} SO '{s4_vbeln}' ({s4_unit_price} {s4_ccy})."
        ),
        severity: ProposalSeverity::Critical,
        required_human_roles: vec![Role::Accountant, Role::Buyer],
        evidence: serde_json::json!({
            "anomaly": anomaly,
            "b1_company": &b1_co,
            "b1_po_doc_num": b1_doc_num,
            "s4_company": &s4_co,
            "s4_so_vbeln": s4_vbeln,
            "part_id": part_id,
            "b1_item_code": &b1_item_code,
            "current_b1_unit_price": current_b1_unit_price.to_string(),
            "s4_unit_price": s4_unit_price.to_string(),
            "target_b1_unit_price": target_b1_unit_price.to_string(),
            "b1_currency": b1_ccy,
            "s4_currency": s4_ccy,
        }),
        action_payload: ProposalAction::AlignIntercompanyPrice {
            b1_company: b1_co,
            b1_po_doc_num: b1_doc_num.to_string(),
            s4_company: s4_co,
            s4_so_vbeln: s4_vbeln.to_string(),
            part_id: part_id.to_string(),
            b1_item_code,
            current_b1_unit_price,
            b1_currency: b1_ccy,
            target_unit_price: target_b1_unit_price,
            s4_currency: s4_ccy,
            align_side: IntercompanyAlignSide::AlignB1ToS4,
        },
    };
    Some((key, req))
}

fn synthesize_counterparty_order(
    anomaly: &ShadowAnomaly,
    snapshot: &SapLandscapeSnapshot,
) -> Option<(String, ProposalRequest)> {
    // Case 1: B1 OPOR missing counterparty S/4 VBAK sales order -> "OPOR:{b1_co}:{doc_num}"
    if let Some(rest) = anomaly.record_id.strip_prefix("OPOR:") {
        let (b1_co_str, doc_num) = rest.split_once(':')?;
        let b1_co = CompanyCode::new(b1_co_str);
        let b1 = snapshot
            .b1_extracts
            .iter()
            .find(|b| normalize_company_code(b.company_code.as_str()) == normalize_company_code(b1_co_str))?;
        let po = b1.opor.iter().find(|p| p.doc_num.trim() == doc_num)?;
        let target_s4_co = anomaly
            .entities
            .get(1)
            .cloned()
            .or_else(|| {
                b1.ocrd
                    .iter()
                    .find(|c| c.card_code.trim() == po.card_code.trim())
                    .and_then(|c| c.intercompany_entity())
                    .map(normalize_company_code)
            })?;

        let s4 = snapshot
            .s4_extracts
            .iter()
            .find(|s| s.companies.contains_key(&target_s4_co) || s.plant_to_company.values().any(|c| c == &target_s4_co))
            .or_else(|| snapshot.s4_extracts.first())?;
        let target_plant = s4
            .plant_to_company
            .iter()
            .find(|(_, c)| *c == &target_s4_co)
            .map(|(p, _)| p.clone())
            .unwrap_or_else(|| PlantId::new(target_s4_co.as_str()));
        let partner_code = s4
            .customer_to_entity
            .iter()
            .find(|(_, c)| normalize_company_code(c.as_str()) == normalize_company_code(b1_co.as_str()))
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| format!("CUST-IC-{}", b1_co.as_str()));
        let currency = Currency::new(&po.doc_cur).unwrap_or(Currency::USD);

        let lines: Vec<CounterpartyOrderLineSpec> = b1
            .por1
            .iter()
            .filter(|l| l.doc_entry == po.doc_entry)
            .enumerate()
            .map(|(idx, l)| {
                let item = b1
                    .oitm
                    .iter()
                    .find(|i| i.item_code.trim() == l.item_code.trim());
                let canon = item
                    .map(|i| {
                        if i.u_corp_matnr.trim().is_empty() {
                            i.item_code.trim().to_string()
                        } else {
                            i.u_corp_matnr.trim().to_string()
                        }
                    })
                    .unwrap_or_else(|| l.item_code.trim().to_string());
                let unit = lookup_s4_mara_uom(snapshot, &canon)
                    .or_else(|| item.map(|i| i.invntry_uom.clone()))
                    .unwrap_or_else(|| "EA".to_string());
                let net_val = l
                    .quantity
                    .checked_mul(l.price)?
                    .round_dp(currency.minor_units());
                Some(CounterpartyOrderLineSpec {
                    line_no: ((idx + 1) * 10) as u32,
                    canonical_part_id: PartId::new(canon.clone()),
                    target_item_code: canon,
                    quantity: l.quantity,
                    unit_price: l.price,
                    net_value: net_val,
                    unit,
                    warehouse_or_plant: target_plant.as_str().to_string(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if lines.is_empty() {
            return None;
        }

        let counterparty_vbeln = format!("SO-IC-{doc_num}");
        let key = format!("ic-counterparty:S4:{target_s4_co}:for:{b1_co}:{doc_num}");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: target_s4_co.clone(),
            plant: Some(target_plant.clone()),
            title: format!(
                "Create Counterparty S/4 SO {counterparty_vbeln} in {target_s4_co} for B1 {b1_co} PO {doc_num}"
            ),
            summary: format!(
                "Synthesize missing S/4 intercompany sales order '{counterparty_vbeln}' (BSTNK='{doc_num}', {} line(s), {currency}) in {target_s4_co} to pair orphaned B1 {b1_co} OPOR '{doc_num}'.",
                lines.len()
            ),
            severity: ProposalSeverity::Critical,
            required_human_roles: vec![Role::SalesRep, Role::Accountant, Role::Buyer],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "source_system": "business_one",
                "source_company": &b1_co,
                "source_doc_num": doc_num,
                "target_system": "s4_hana",
                "target_company": &target_s4_co,
                "counterparty_doc_num": &counterparty_vbeln,
                "lines": &lines,
            }),
            action_payload: ProposalAction::CreateCounterpartyOrder {
                source_system: SapTargetSystem::BusinessOne,
                source_company: b1_co,
                source_doc_num: doc_num.to_string(),
                target_system: SapTargetSystem::S4Hana,
                target_company: target_s4_co,
                target_plant: Some(target_plant),
                counterparty_doc_num: counterparty_vbeln,
                partner_code,
                currency,
                doc_date: po.doc_date,
                due_date: po.doc_due_date,
                lines,
            },
        };
        return Some((key, req));
    }

    // Case 2: S/4 VBAK missing counterparty B1 OPOR purchase order -> "VBAK:{s4_co}:{vbeln}"
    if let Some(rest) = anomaly.record_id.strip_prefix("VBAK:") {
        let (s4_co_str, vbeln) = rest.split_once(':')?;
        let s4_co = CompanyCode::new(s4_co_str);
        let target_b1_co = anomaly.entities.get(1)?.clone();
        let b1 = snapshot.b1_extracts.iter().find(|b| {
            normalize_company_code(b.company_code.as_str())
                == normalize_company_code(target_b1_co.as_str())
        })?;
        let (hdr, s4_lines): (&VbakRow, Vec<&VbapRow>) =
            snapshot.s4_extracts.iter().find_map(|s4| {
                let h = s4.vbak.iter().find(|r| r.vbeln.trim() == vbeln)?;
                let ls: Vec<&VbapRow> = s4
                    .vbap
                    .iter()
                    .filter(|l| l.vbeln.trim() == vbeln)
                    .collect();
                Some((h, ls))
            })?;
        if s4_lines.is_empty() {
            return None;
        }
        let currency = Currency::new(&hdr.waerk).unwrap_or(Currency::USD);
        let partner_code = b1
            .ocrd
            .iter()
            .find(|c| {
                c.intercompany_entity()
                    .map(normalize_company_code)
                    .is_some_and(|e| e == normalize_company_code(s4_co.as_str()))
            })
            .map(|c| c.card_code.clone())
            .unwrap_or_else(|| format!("V-IC-{}", s4_co.as_str()));
        let default_whs = b1
            .oitw
            .first()
            .map(|w| w.whs_code.clone())
            .unwrap_or_else(|| "WH01".to_string());

        let lines: Vec<CounterpartyOrderLineSpec> = s4_lines
            .iter()
            .enumerate()
            .map(|(idx, l)| {
                let matnr = l.matnr.trim();
                let b1_item = b1
                    .oitm
                    .iter()
                    .find(|i| i.u_corp_matnr.trim() == matnr || i.item_code.trim() == matnr)
                    .map(|i| i.item_code.trim().to_string())
                    .unwrap_or_else(|| matnr.to_string());
                CounterpartyOrderLineSpec {
                    line_no: idx as u32,
                    canonical_part_id: PartId::new(matnr),
                    target_item_code: b1_item,
                    quantity: l.kwmeng,
                    unit_price: l.unit_price(),
                    net_value: l.netwr,
                    unit: if l.vrkme.trim().is_empty() {
                        "EA".to_string()
                    } else {
                        l.vrkme.trim().to_string()
                    },
                    warehouse_or_plant: default_whs.clone(),
                }
            })
            .collect();

        let counterparty_po = format!("PO-IC-{vbeln}");
        let key = format!("ic-counterparty:B1:{target_b1_co}:for:{s4_co}:{vbeln}");
        let req = ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::SapDirtyDataRepair,
            company: target_b1_co.clone(),
            plant: Some(b1.plant_id.clone()),
            title: format!(
                "Create Counterparty B1 PO {counterparty_po} in {target_b1_co} for S/4 {s4_co} SO {vbeln}"
            ),
            summary: format!(
                "Synthesize missing B1 {target_b1_co} OPOR '{counterparty_po}' (NumAtCard='{vbeln}', {} line(s), {currency}) to pair orphaned S/4 {s4_co} intercompany SO '{vbeln}'.",
                lines.len()
            ),
            severity: ProposalSeverity::Critical,
            required_human_roles: vec![Role::Buyer, Role::Accountant],
            evidence: serde_json::json!({
                "anomaly": anomaly,
                "source_system": "s4_hana",
                "source_company": &s4_co,
                "source_doc_num": vbeln,
                "target_system": "business_one",
                "target_company": &target_b1_co,
                "counterparty_doc_num": &counterparty_po,
                "lines": &lines,
            }),
            action_payload: ProposalAction::CreateCounterpartyOrder {
                source_system: SapTargetSystem::S4Hana,
                source_company: s4_co,
                source_doc_num: vbeln.to_string(),
                target_system: SapTargetSystem::BusinessOne,
                target_company: target_b1_co,
                target_plant: Some(b1.plant_id.clone()),
                counterparty_doc_num: counterparty_po,
                partner_code,
                currency,
                doc_date: hdr.audat.unwrap_or(snapshot.as_of_date),
                due_date: hdr.vdatu,
                lines,
            },
        };
        return Some((key, req));
    }

    None
}

fn synthesize_b1_rescue_sto(anomaly: &ShadowAnomaly) -> Option<(String, ProposalRequest)> {
    let plan = anomaly.rescue_plan.as_ref()?;
    let key = format!(
        "rescue-b1:{}:{}:{}",
        plan.b1_entity, plan.b1_doc_num, plan.b1_item_code
    );
    let leg_desc: Vec<String> = plan
        .legs
        .iter()
        .map(|l| {
            format!(
                "{} {} from {}/{}/{} ({}d)",
                l.transfer_qty,
                l.unit,
                l.from_company,
                l.from_plant,
                l.from_storage_location,
                l.estimated_lead_days
            )
        })
        .collect();

    let req = ProposalRequest {
        id: None,
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: plan.b1_entity.clone(),
        plant: Some(plan.b1_plant.clone()),
        title: format!(
            "Blind B1 ATP Rescue STO: {} {} of {} -> {}/{}",
            plan.rescued_qty, plan.unit, plan.canonical_part_id, plan.b1_entity, plan.b1_plant
        ),
        summary: format!(
            "Rescue B1 {} customer order '{}' (customer '{}') stockout of {} {} for '{}' (corp '{}') via intercompany STO: {}.",
            plan.b1_entity,
            plan.b1_doc_num,
            plan.customer_code,
            plan.shortfall_qty,
            plan.unit,
            plan.b1_item_code,
            plan.canonical_part_id,
            leg_desc.join(" + ")
        ),
        severity: map_severity(anomaly.severity),
        required_human_roles: vec![Role::Planner, Role::Buyer],
        evidence: serde_json::json!({
            "anomaly": anomaly,
            "rescue_plan": plan,
        }),
        action_payload: ProposalAction::RescueB1Stockout {
            b1_company: plan.b1_entity.clone(),
            b1_plant: plan.b1_plant.clone(),
            b1_doc_num: plan.b1_doc_num.clone(),
            customer_code: plan.customer_code.clone(),
            canonical_part_id: plan.canonical_part_id.clone(),
            b1_item_code: plan.b1_item_code.clone(),
            shortfall_qty: plan.shortfall_qty,
            rescued_qty: plan.rescued_qty,
            unit: plan.unit,
            legs: plan.legs.clone(),
        },
    };
    Some((key, req))
}

// ============================================================================
// Execution / Snapshot Mutation Helpers
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn apply_fix_sap_uom(
    snapshot: &mut SapLandscapeSnapshot,
    target_system: SapTargetSystem,
    company: &CompanyCode,
    table: &str,
    part_id: &str,
    field: &str,
    standardized_uom: &str,
    parent_part: Option<&str>,
    bom_id: Option<&str>,
) -> bool {
    let mut changed = false;
    match (target_system, table) {
        (SapTargetSystem::S4Hana, "MARA") => {
            for s4 in &mut snapshot.s4_extracts {
                for row in &mut s4.mara {
                    if row.matnr.trim() == part_id {
                        if field.eq_ignore_ascii_case("GEWEI") {
                            row.gewei = standardized_uom.to_string();
                            changed = true;
                        } else {
                            row.meins = standardized_uom.to_string();
                            changed = true;
                        }
                    }
                }
            }
        }
        (SapTargetSystem::S4Hana, "STPO") => {
            for s4 in &mut snapshot.s4_extracts {
                for row in &mut s4.stpo {
                    let bom_ok = bom_id.is_none_or(|b| row.stlnr.trim() == b);
                    let parent_ok = parent_part.is_none_or(|p| row.matnr.trim() == p);
                    if bom_ok && parent_ok && row.idnrk.trim() == part_id {
                        row.meins = standardized_uom.to_string();
                        changed = true;
                    }
                }
            }
        }
        (SapTargetSystem::BusinessOne, "OITM") => {
            let target_unit = Unit::parse(standardized_uom).ok();
            for b1 in &mut snapshot.b1_extracts {
                if normalize_company_code(b1.company_code.as_str())
                    != normalize_company_code(company.as_str())
                {
                    continue;
                }
                for row in &mut b1.oitm {
                    if row.item_code.trim() == part_id {
                        if field.eq_ignore_ascii_case("BuyUnitMsr") {
                            row.buy_unit_msr = standardized_uom.to_string();
                            changed = true;
                        } else {
                            row.invntry_uom = standardized_uom.to_string();
                            // Also keep BuyUnitMsr dimension-consistent if it would otherwise clash.
                            if !row.buy_unit_msr.trim().is_empty()
                                && let Some(tu) = target_unit
                            {
                                let buy_dim_mismatch = match Unit::parse(&row.buy_unit_msr) {
                                    Ok(bu) => {
                                        bu.dimension() != tu.dimension()
                                            && !matches!(bu, Unit::Pack | Unit::Roll | Unit::Set)
                                    }
                                    Err(_) => true,
                                };
                                if buy_dim_mismatch {
                                    row.buy_unit_msr = standardized_uom.to_string();
                                }
                            }
                            changed = true;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    changed
}

fn apply_break_bom_cycle(
    snapshot: &mut SapLandscapeSnapshot,
    target_system: SapTargetSystem,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    edge_parent: &str,
    edge_child: &str,
    bom_id: Option<&str>,
) -> bool {
    let mut changed = false;
    match target_system {
        SapTargetSystem::S4Hana => {
            let target_parent = edge_parent.trim();
            let target_child = edge_child.trim();
            for s4 in &mut snapshot.s4_extracts {
                let stlnr_plant: BTreeMap<String, String> = s4
                    .stko
                    .iter()
                    .filter(|h| !h.werks.trim().is_empty())
                    .map(|h| (h.stlnr.trim().to_string(), h.werks.trim().to_string()))
                    .collect();
                let before = s4.stpo.len();
                s4.stpo.retain(|row| {
                    let same_edge =
                        row.matnr.trim() == target_parent && row.idnrk.trim() == target_child;
                    if !same_edge {
                        return true;
                    }
                    let bom_match = bom_id.is_none_or(|b| row.stlnr.trim() == b);
                    let row_plant = if !row.werks.trim().is_empty() {
                        row.werks.trim()
                    } else {
                        stlnr_plant
                            .get(row.stlnr.trim())
                            .map(String::as_str)
                            .unwrap_or("")
                    };
                    let plant_match = plant.is_none_or(|p| row_plant.is_empty() || row_plant == p.as_str());
                    !(bom_match && plant_match)
                });
                if s4.stpo.len() < before {
                    changed = true;
                }
            }
        }
        SapTargetSystem::BusinessOne => {
            for b1 in &mut snapshot.b1_extracts {
                if normalize_company_code(b1.company_code.as_str())
                    != normalize_company_code(company.as_str())
                {
                    continue;
                }
                let sku_to_corp = build_b1_sku_to_corp(b1);
                let before = b1.itt1.len();
                b1.itt1.retain(|row| {
                    !b1_itt1_edge_matches(row, edge_parent, edge_child, &sku_to_corp)
                });
                if b1.itt1.len() < before {
                    changed = true;
                }
            }
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn apply_align_ic_price(
    snapshot: &mut SapLandscapeSnapshot,
    b1_company: &CompanyCode,
    b1_po_doc_num: &str,
    _s4_company: &CompanyCode,
    s4_so_vbeln: &str,
    part_id: &str,
    b1_item_code: &str,
    target_unit_price: Decimal,
    align_side: IntercompanyAlignSide,
) -> bool {
    let mut changed = false;
    match align_side {
        IntercompanyAlignSide::AlignB1ToS4 => {
            for b1 in &mut snapshot.b1_extracts {
                if normalize_company_code(b1.company_code.as_str())
                    != normalize_company_code(b1_company.as_str())
                {
                    continue;
                }
                let matching_entries: Vec<u64> = b1
                    .opor
                    .iter()
                    .filter(|p| p.doc_num.trim() == b1_po_doc_num)
                    .map(|p| p.doc_entry)
                    .collect();
                for line in &mut b1.por1 {
                    if matching_entries.contains(&line.doc_entry)
                        && (line.item_code.trim() == b1_item_code
                            || line.item_code.trim() == part_id)
                    {
                        line.price = target_unit_price;
                        changed = true;
                    }
                }
            }
        }
        IntercompanyAlignSide::AlignS4ToB1 => {
            for s4 in &mut snapshot.s4_extracts {
                for line in &mut s4.vbap {
                    if line.vbeln.trim() == s4_so_vbeln && line.matnr.trim() == part_id {
                        if let Some(ext) = line.kwmeng.checked_mul(target_unit_price) {
                            line.netwr = ext.round_dp(2);
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn apply_create_counterparty_order(
    snapshot: &mut SapLandscapeSnapshot,
    source_company: &CompanyCode,
    source_doc_num: &str,
    target_system: SapTargetSystem,
    target_company: &CompanyCode,
    target_plant: Option<&PlantId>,
    counterparty_doc_num: &str,
    partner_code: &str,
    currency: Currency,
    doc_date: chrono::NaiveDate,
    due_date: Option<chrono::NaiveDate>,
    lines: &[CounterpartyOrderLineSpec],
) -> bool {
    match target_system {
        SapTargetSystem::S4Hana => {
            let s4_idx = snapshot
                .s4_extracts
                .iter()
                .position(|s| {
                    s.companies.contains_key(target_company)
                        || s.plant_to_company.values().any(|c| c == target_company)
                })
                .or_else(|| (!snapshot.s4_extracts.is_empty()).then_some(0));
            let Some(idx) = s4_idx else {
                return false;
            };
            let s4 = &mut snapshot.s4_extracts[idx];
            if s4.vbak.iter().any(|h| h.vbeln.trim() == counterparty_doc_num) {
                return false;
            }
            let vkorg = target_plant
                .map(|p| p.as_str().to_string())
                .unwrap_or_else(|| target_company.as_str().to_string());
            s4.customer_to_entity
                .entry(partner_code.to_string())
                .or_insert_with(|| source_company.clone());
            s4.vbak.push(VbakRow {
                vbeln: counterparty_doc_num.to_string(),
                vkorg: vkorg.clone(),
                kunnr: partner_code.to_string(),
                waerk: currency.as_str().to_string(),
                bstnk: source_doc_num.to_string(),
                audat: Some(doc_date),
                vdatu: due_date,
            });
            for l in lines {
                s4.vbap.push(VbapRow {
                    vbeln: counterparty_doc_num.to_string(),
                    posnr: format!("{:06}", l.line_no),
                    matnr: l.canonical_part_id.as_str().to_string(),
                    werks: if l.warehouse_or_plant.is_empty() {
                        vkorg.clone()
                    } else {
                        l.warehouse_or_plant.clone()
                    },
                    kwmeng: l.quantity,
                    netwr: l.net_value,
                    bstnk: source_doc_num.to_string(),
                    vrkme: l.unit.clone(),
                });
            }
            true
        }
        SapTargetSystem::BusinessOne => {
            let Some(b1) = snapshot.b1_extracts.iter_mut().find(|b| {
                normalize_company_code(b.company_code.as_str())
                    == normalize_company_code(target_company.as_str())
            }) else {
                return false;
            };
            if b1.opor.iter().any(|p| p.doc_num.trim() == counterparty_doc_num) {
                return false;
            }
            if !b1.ocrd.iter().any(|c| c.card_code.trim() == partner_code) {
                b1.ocrd.push(OcrdRow {
                    card_code: partner_code.to_string(),
                    card_name: format!("Intercompany Sister Entity {}", source_company),
                    card_type: "S".to_string(),
                    lic_trad_num: String::new(),
                    currency: currency.as_str().to_string(),
                    u_intercompany_code: source_company.as_str().to_string(),
                });
            }
            let next_entry = b1
                .opor
                .iter()
                .map(|p| p.doc_entry)
                .max()
                .unwrap_or(1000)
                + 1;
            b1.opor.push(OporRow {
                doc_entry: next_entry,
                doc_num: counterparty_doc_num.to_string(),
                card_code: partner_code.to_string(),
                doc_date,
                doc_due_date: due_date,
                doc_cur: currency.as_str().to_string(),
                num_at_card: source_doc_num.to_string(),
            });
            for l in lines {
                b1.por1.push(Por1Row {
                    doc_entry: next_entry,
                    line_num: l.line_no,
                    item_code: l.target_item_code.clone(),
                    quantity: l.quantity,
                    price: l.unit_price,
                    open_qty: l.quantity,
                    whs_code: l.warehouse_or_plant.clone(),
                });
            }
            true
        }
    }
}

fn apply_rescue_b1_stockout(
    snapshot: &mut SapLandscapeSnapshot,
    b1_company: &CompanyCode,
    b1_doc_num: &str,
    b1_item_code: &str,
    legs: &[bomcad_sap_bridge::RescueTransferLeg],
) -> bool {
    let mut changed = false;
    let as_of = snapshot.as_of_date;
    let fx_table = snapshot.fx_table.clone();

    for (leg_idx, leg) in legs.iter().enumerate() {
        // 1. Deduct stock from S/4 donor plant (and keep MB51 / MBEW / ACDOCA reconciled).
        for s4 in &mut snapshot.s4_extracts {
            let donor_unit = s4
                .mara
                .iter()
                .find(|m| m.matnr.trim() == leg.canonical_part_id.as_str())
                .and_then(|m| Unit::parse(&m.meins).ok())
                .unwrap_or(leg.unit);
            let take_donor_qty = Qty::new(leg.transfer_qty, leg.unit)
                .convert_to(donor_unit)
                .map(|q| q.value)
                .unwrap_or(leg.transfer_qty);

            let Some(mard_idx) = s4.mard.iter().position(|m| {
                m.werks.trim() == leg.from_plant.as_str()
                    && m.lgort.trim() == leg.from_storage_location.as_str()
                    && m.matnr.trim() == leg.canonical_part_id.as_str()
            }) else {
                continue;
            };

            let donor_co = s4.resolve_company_for_plant(leg.from_plant.as_str());
            let donor_func_ccy = s4.functional_currency(&donor_co);
            let unit_cost_before = estimate_s4_donor_unit_cost(
                s4,
                leg.from_plant.as_str(),
                leg.canonical_part_id.as_str(),
                donor_func_ccy,
                as_of,
                &fx_table,
            );
            let val_delta = take_donor_qty
                .checked_mul(unit_cost_before)
                .map(|v| v.round_dp(donor_func_ccy.minor_units()))
                .unwrap_or(Decimal::ZERO);

            let mard_row = &mut s4.mard[mard_idx];
            mard_row.labst = (mard_row.labst - take_donor_qty).max(Decimal::ZERO);
            changed = true;

            let plant_has_mb51 = s4
                .mb51
                .iter()
                .any(|m| m.werks.trim() == leg.from_plant.as_str());
            if plant_has_mb51 {
                s4.mb51.push(Mb51Row {
                    mblnr: format!(
                        "STO-RESCUE-{b1_company}-{b1_doc_num}-{}-{leg_idx}",
                        leg.canonical_part_id
                    ),
                    bwart: "641".to_string(),
                    matnr: leg.canonical_part_id.as_str().to_string(),
                    werks: leg.from_plant.as_str().to_string(),
                    lgort: leg.from_storage_location.as_str().to_string(),
                    menge: take_donor_qty,
                    dmbtr: val_delta,
                    waers: donor_func_ccy.as_str().to_string(),
                    budat: as_of,
                    meins: donor_unit.to_string(),
                    shkzg: "H".to_string(),
                    ebeln: String::new(),
                    aufnr: String::new(),
                });
            }

            // Keep MBEW valuation synchronized if present for this valuation area/material.
            if let Some(mbew) = s4.mbew.iter_mut().find(|v| {
                v.bwkey.trim() == leg.from_plant.as_str()
                    && v.matnr.trim() == leg.canonical_part_id.as_str()
            }) {
                let mbew_unit = mbew.effective_unit_price();
                let mbew_delta = take_donor_qty
                    .checked_mul(mbew_unit)
                    .map(|v| v.round_dp(donor_func_ccy.minor_units()))
                    .unwrap_or(Decimal::ZERO);
                mbew.lbkum = (mbew.lbkum - take_donor_qty).max(Decimal::ZERO);
                mbew.salk3 = (mbew.salk3 - mbew_delta).max(Decimal::ZERO);
            }

            // Keep ACDOCA inventory GL synchronized if this donor company has ACDOCA rows.
            let co_has_acdoca = s4
                .acdoca
                .iter()
                .any(|a| normalize_company_code(&a.rbukrs) == donor_co);
            if co_has_acdoca && val_delta > Decimal::ZERO {
                let belnr = format!(
                    "STO-{b1_company}-{b1_doc_num}-{}-{leg_idx}",
                    leg.canonical_part_id
                );
                s4.acdoca.push(AcdocaRow {
                    rbukrs: donor_co.as_str().to_string(),
                    belnr: belnr.clone(),
                    docln: "000001".to_string(),
                    racct: "1250".to_string(),
                    tsl: val_delta,
                    rtcur: donor_func_ccy.as_str().to_string(),
                    hsl: val_delta,
                    rhcur: donor_func_ccy.as_str().to_string(),
                    budat: as_of,
                    vbund: leg.to_company.as_str().to_string(),
                    ps_posid: String::new(),
                    sgtxt: format!("IC STO Rescue to {}/{}", leg.to_company, leg.to_plant),
                });
                s4.acdoca.push(AcdocaRow {
                    rbukrs: donor_co.as_str().to_string(),
                    belnr,
                    docln: "000002".to_string(),
                    racct: "1320".to_string(),
                    tsl: -val_delta,
                    rtcur: donor_func_ccy.as_str().to_string(),
                    hsl: -val_delta,
                    rhcur: donor_func_ccy.as_str().to_string(),
                    budat: as_of,
                    vbund: leg.to_company.as_str().to_string(),
                    ps_posid: String::new(),
                    sgtxt: format!("IC STO Rescue GI from {}/{}", leg.from_plant, leg.from_storage_location),
                });
            }
            break;
        }

        // 2. Receive stock into regional B1 warehouse (and keep OITM / OIGN / OJDT-JDT1 reconciled).
        if let Some(b1) = snapshot.b1_extracts.iter_mut().find(|b| {
            normalize_company_code(b.company_code.as_str())
                == normalize_company_code(b1_company.as_str())
        }) {
            let item_avg_price = b1
                .oitm
                .iter()
                .find(|i| i.item_code.trim() == b1_item_code)
                .map(|i| i.avg_price)
                .unwrap_or(Decimal::ZERO);

            let whs_avg_price = if let Some(w) = b1.oitw.iter_mut().find(|w| {
                w.item_code.trim() == b1_item_code
                    && w.whs_code.trim() == leg.to_warehouse.as_str()
            }) {
                w.on_hand += leg.transfer_qty;
                if w.avg_price > Decimal::ZERO {
                    w.avg_price
                } else {
                    item_avg_price
                }
            } else {
                b1.oitw.push(OitwRow {
                    item_code: b1_item_code.to_string(),
                    whs_code: leg.to_warehouse.as_str().to_string(),
                    on_hand: leg.transfer_qty,
                    is_commited: Decimal::ZERO,
                    on_order: Decimal::ZERO,
                    avg_price: item_avg_price,
                });
                item_avg_price
            };

            if let Some(item) = b1.oitm.iter_mut().find(|i| i.item_code.trim() == b1_item_code) {
                item.on_hand += leg.transfer_qty;
            }

            let has_b1_movements = !b1.oign.is_empty() || !b1.oige.is_empty();
            if has_b1_movements {
                let next_gr = b1.oign.iter().map(|g| g.doc_entry).max().unwrap_or(5000) + 1;
                b1.oign.push(OignRow {
                    doc_entry: next_gr,
                    doc_num: format!(
                        "GR-STO-{b1_company}-{b1_doc_num}-{}-{leg_idx}",
                        leg.canonical_part_id
                    ),
                    doc_date: as_of,
                    item_code: b1_item_code.to_string(),
                    whs_code: leg.to_warehouse.as_str().to_string(),
                    quantity: leg.transfer_qty,
                    price: whs_avg_price,
                    currency: b1.functional_currency.as_str().to_string(),
                    comments: format!("IC STO Rescue receipt from {}/{}", leg.from_company, leg.from_plant),
                });
            }

            let b1_val_delta = leg
                .transfer_qty
                .checked_mul(whs_avg_price)
                .map(|v| v.round_dp(b1.functional_currency.minor_units()))
                .unwrap_or(Decimal::ZERO);
            if !b1.jdt1.is_empty() && b1_val_delta > Decimal::ZERO {
                let next_trans = b1
                    .ojdt
                    .iter()
                    .map(|j| j.trans_id)
                    .chain(b1.jdt1.iter().map(|l| l.trans_id))
                    .max()
                    .unwrap_or(9000)
                    + 1;
                b1.ojdt.push(OjdtRow {
                    trans_id: next_trans,
                    ref_date: as_of,
                    memo: format!("IC STO Rescue from {}/{}", leg.from_company, leg.from_plant),
                    base_ref: format!(
                        "STO-{b1_company}-{b1_doc_num}-{}-{leg_idx}",
                        leg.canonical_part_id
                    ),
                });
                b1.jdt1.push(Jdt1Row {
                    trans_id: next_trans,
                    line_id: 0,
                    account: "1300".to_string(),
                    debit: b1_val_delta,
                    credit: Decimal::ZERO,
                    fc_currency: String::new(),
                    fc_debit: Decimal::ZERO,
                    fc_credit: Decimal::ZERO,
                    line_memo: format!("STO Rescue inventory receipt {b1_item_code}"),
                });
                b1.jdt1.push(Jdt1Row {
                    trans_id: next_trans,
                    line_id: 1,
                    account: "2300".to_string(),
                    debit: Decimal::ZERO,
                    credit: b1_val_delta,
                    fc_currency: String::new(),
                    fc_debit: Decimal::ZERO,
                    fc_credit: Decimal::ZERO,
                    line_memo: format!("IC payable to {}", leg.from_company),
                });
            }
            changed = true;
        }
    }

    changed
}

fn estimate_s4_donor_unit_cost(
    s4: &bomcad_sap_bridge::S4Extract,
    werks: &str,
    matnr: &str,
    func_ccy: Currency,
    as_of: chrono::NaiveDate,
    fx: &bomcad_erp_core::FxTable,
) -> Decimal {
    if let Some(mbew) = s4
        .mbew
        .iter()
        .find(|m| m.bwkey.trim() == werks && m.matnr.trim() == matnr)
    {
        return mbew.effective_unit_price();
    }
    let mut val_sum = Decimal::ZERO;
    let mut qty_sum = Decimal::ZERO;
    for m in &s4.mb51 {
        if m.werks.trim() == werks && m.matnr.trim() == matnr && m.menge.abs() > Decimal::ZERO {
            let row_ccy = Currency::new(&m.waers).unwrap_or(func_ccy);
            let amt = if row_ccy == func_ccy {
                m.dmbtr.abs()
            } else {
                fx.convert(Money::new(m.dmbtr.abs(), row_ccy), func_ccy, m.budat)
                    .map(|x| x.amount)
                    .unwrap_or_else(|_| m.dmbtr.abs())
            };
            if amt > Decimal::ZERO
                && let (Some(next_val), Some(next_qty)) = (
                    val_sum.checked_add(amt),
                    qty_sum.checked_add(m.menge.abs()),
                )
            {
                val_sum = next_val;
                qty_sum = next_qty;
            }
        }
    }
    if qty_sum > Decimal::ZERO
        && let Some(avg) = val_sum.checked_div(qty_sum)
    {
        return avg;
    }
    if let Some(ekpo) = s4.ekpo.iter().find(|e| e.matnr.trim() == matnr && e.netpr > Decimal::ZERO) {
        let po_ccy = s4
            .ekko
            .iter()
            .find(|h| h.ebeln.trim() == ekpo.ebeln.trim())
            .and_then(|h| Currency::new(&h.waers).ok())
            .unwrap_or(func_ccy);
        return fx
            .convert(Money::new(ekpo.netpr, po_ccy), func_ccy, as_of)
            .map(|x| x.amount)
            .unwrap_or(ekpo.netpr);
    }
    Decimal::ZERO
}

fn diff_eliminated_codes(before: &[ShadowAnomaly], after: &[ShadowAnomaly]) -> Vec<String> {
    let mut after_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for a in after {
        *after_counts.entry(a.code.as_str()).or_insert(0) += 1;
    }
    let mut eliminated = Vec::new();
    for a in before {
        if let Some(cnt) = after_counts.get_mut(a.code.as_str())
            && *cnt > 0
        {
            *cnt -= 1;
            continue;
        }
        eliminated.push(a.code.clone());
    }
    eliminated
}

//! AS9102 First Article Inspection, Certificate of Conformance, and merged Cert Packets.

use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use bomcad_docs_pdf::{
    As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2, As9102MaterialRecord,
    As9102SpecialProcessRecord, AsBuiltComponentLot, CertificateOfConformanceData, PartyAddress,
    QaSignOff, merge_pdf_bytes, render_as9102_fai_pdf, render_coc_pdf, validate_coc_doc,
};
use bomcad_erp_core::{
    Actor, CompanyBranding, CompanyCode, EventFilter, EventStore, PartId, PlantId, Qty, Revision,
    Unit, WbsId,
};
use bomcad_ledger::{RemnantLedger, StockEventPayload};
use bomcad_master::{
    BomRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord, SalesOrderRecord,
    VendorRecord, WorkOrderRecord,
};
use bomcad_ops::{OpsEngine, OutsideProcessRecord, WorkOrderId};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb, TenantFileRow};
use bomcad_quality::service::hydrate_quality_engine;
use bomcad_quality::{Characteristic, InspectionPlanId, InspectionRecord, QualityEngine};
use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, collect_entity_tenant_files,
    company_branding_from_master, enforce_pdm_release_policy, is_blocked_pdm_state,
    is_cad_or_drawing_file, is_pdf_tenant_file, party_from_branding, party_from_postal_address,
    pdf_artifact, push_unique_pdf, read_tenant_file_bytes, resolve_actor_id_label_opt,
    resolve_and_enforce_read, resolve_attachment_pdf_bytes,
};

struct HydratedWorkOrderContext {
    wo_id: String,
    part_id: PartId,
    part_name: String,
    part_description: String,
    revision: Revision,
    sales_order_id: Option<String>,
    customer_po: Option<String>,
    wbs_id: Option<WbsId>,
    branding: CompanyBranding,
    manufacturer: PartyAddress,
    customer: Option<PartyAddress>,
    outside_processes: Vec<OutsideProcessRecord>,
    materials: Vec<As9102MaterialRecord>,
    genealogy: Vec<AsBuiltComponentLot>,
    mtr_attachment_ids: Vec<String>,
    remnant_ids: Vec<String>,
}

fn validate_coc(coc: &CertificateOfConformanceData) -> DocsResult<()> {
    validate_coc_doc(coc).map_err(|e| DocsError::Unprocessable {
        code: "COC_EVIDENCE_MISSING",
        message: e.to_string(),
        details: Some(json!({ "certificate_id": coc.certificate_id })),
    })
}

fn hydrate_wo_context(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    wo_id_str: &str,
) -> DocsResult<HydratedWorkOrderContext> {
    let wo_id = WorkOrderId::new(wo_id_str);
    let mut ops = OpsEngine::new("docs-wo");
    ops.replay_orders_from_store(db, Some(company))?;

    let master_wo = db.with_reader(|conn| {
        Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data))
    })?;
    let ops_wo = ops.work_order(&wo_id).cloned();

    let (plant, part_id, revision, sales_order_id, wbs_id) =
        match (ops_wo.as_ref(), master_wo.as_ref()) {
            (Some(o), Some(m)) => (
                o.plant.clone(),
                o.part_id.clone(),
                o.revision.clone(),
                m.sales_order_id.clone(),
                o.wbs_id.clone().or_else(|| m.wbs_id.clone()),
            ),
            (Some(o), None) => (
                o.plant.clone(),
                o.part_id.clone(),
                o.revision.clone(),
                None,
                o.wbs_id.clone(),
            ),
            (None, Some(m)) => {
                if &m.company != company {
                    return Err(DocsError::NotFound(format!(
                        "work order '{wo_id_str}' not found in company '{}'",
                        company.as_str()
                    )));
                }
                (
                    m.plant_id.clone(),
                    m.item_id.clone(),
                    m.revision.clone(),
                    m.sales_order_id.clone(),
                    m.wbs_id.clone(),
                )
            }
            (None, None) => {
                return Err(DocsError::NotFound(format!(
                    "work order '{wo_id_str}' not found"
                )));
            }
        };

    if !actor.can_access_scope(company, Some(&plant)) {
        return Err(DocsError::Forbidden(
            "work order is outside caller scope".into(),
        ));
    }

    let item_rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data))
    })?;
    let part_name = item_rec
        .as_ref()
        .map(|i| i.name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| part_id.as_str().to_string());
    let part_description = item_rec
        .as_ref()
        .map(|i| {
            if i.description.trim().is_empty() {
                i.name.clone()
            } else {
                i.description.clone()
            }
        })
        .unwrap_or_else(|| part_name.clone());

    let branding = company_branding_from_master(db, company)?;
    let manufacturer = party_from_branding(&branding);

    let mut customer_po: Option<String> = None;
    let mut customer: Option<PartyAddress> = None;
    if let Some(ref so_id) = sales_order_id
        && let Some(so) = db.with_reader(|conn| {
            Ok(MasterStore::get::<SalesOrderRecord>(conn, so_id)?.map(|s| s.data))
        })?
    {
        customer_po = so.customer_po.clone();
        let cust = db.with_reader(|conn| {
            Ok(
                MasterStore::get::<CustomerRecord>(conn, so.customer_id.as_str())?
                    .map(|s| s.data),
            )
        })?;
        customer = Some(match cust {
            Some(cust) => {
                let addr = so
                    .ship_to
                    .as_ref()
                    .or(cust.shipping_address.as_ref())
                    .or(cust.billing_address.as_ref());
                party_from_postal_address(
                    if cust.name.trim().is_empty() {
                        cust.id.as_str().to_string()
                    } else {
                        cust.name
                    },
                    None,
                    addr,
                    cust.email,
                    cust.phone,
                    None,
                )
            }
            None => party_from_postal_address(
                so.customer_id.as_str().to_string(),
                None,
                so.ship_to.as_ref(),
                None,
                None,
                None,
            ),
        });
    }

    let remnant_ledger = RemnantLedger::project_from_store(db, company)?;
    let remnant_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("remnant".to_string()),
        event_type: Some("stock.remnant_cut".to_string()),
        ..Default::default()
    })?;

    let mut materials = Vec::new();
    let mut genealogy = Vec::new();
    let mut mtr_attachment_ids = Vec::new();
    let mut remnant_ids = Vec::new();
    let mut seen_remnants = BTreeSet::new();
    let mut pos_idx = 0usize;

    for ev in remnant_events {
        let ev_order = ev.payload.get("order_id").and_then(Value::as_str);
        if ev_order != Some(wo_id_str) {
            continue;
        }
        let Some(rem_id) = ev.payload.get("remnant_id").and_then(Value::as_str) else {
            continue;
        };
        if !seen_remnants.insert(rem_id.to_string()) {
            continue;
        }
        remnant_ids.push(rem_id.to_string());
        if let Some(rec) = remnant_ledger.get(rem_id) {
            if let Some(ref att) = rec.mtr_attachment_id
                && !att.trim().is_empty()
                && !mtr_attachment_ids.contains(att)
            {
                mtr_attachment_ids.push(att.clone());
            }
            let heat = Some(rec.heat_number.trim())
                .filter(|h| !h.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| rec.lot_id.as_ref().map(|l| l.as_str().to_string()));
            let melt = rec
                .dfars_melt_country
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            materials.push(As9102MaterialRecord {
                material_name: match melt {
                    Some(mc) => format!("{} ({}) · melted in {mc}", rec.alloy, rec.part_id.as_str()),
                    None => format!("{} ({})", rec.alloy, rec.part_id.as_str()),
                },
                specification_number: None,
                material_code: Some(rec.part_id.as_str().to_string()),
                supplier: None,
                heat_or_lot_number: heat.clone(),
                mtr_certificate_number: None,
                customer_approved_supplier: None,
            });
            pos_idx += 1;
            let consumed_in = ev
                .payload
                .get("total_consumed_in")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Decimal>().ok())
                .unwrap_or(Decimal::ONE);
            genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{:02}", pos_idx * 10),
                part_id: rec.part_id.clone(),
                revision: None,
                description: match heat.as_deref() {
                    Some(h) => format!("Bar Stock {} (Heat {h})", rec.alloy),
                    None => format!("Bar Stock {}", rec.alloy),
                },
                lot_id: rec.lot_id.clone(),
                child_serial_no: None,
                supplier_or_plant: plant_label(db, &rec.plant),
                quantity: Qty::new(consumed_in, Unit::In),
            });
        }
    }

    let stock_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("stock".to_string()),
        event_type: Some("stock.issued".to_string()),
        ..Default::default()
    })?;
    for ev in stock_events {
        if let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload)
            && p.order_id.as_deref() == Some(wo_id_str)
        {
            pos_idx += 1;
            let src_plant = p
                .source_key
                .as_ref()
                .map(|k| k.plant.clone())
                .unwrap_or_else(|| plant.clone());
            let component = db
                .with_reader(|conn| {
                    Ok(MasterStore::get::<ItemRecord>(conn, p.part_id.as_str())?.map(|s| s.data))
                })
                .ok()
                .flatten();
            genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{:02}", pos_idx * 10),
                part_id: p.part_id.clone(),
                revision: component.as_ref().and_then(|c| c.revision.clone()),
                description: component
                    .map(|c| c.name)
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| p.part_id.as_str().to_string()),
                lot_id: p.lot_id.clone(),
                child_serial_no: p.serial_no.clone(),
                supplier_or_plant: plant_label(db, &src_plant),
                quantity: Qty::new(p.base_qty.abs(), p.base_unit),
            });
        }
    }

    let outside_processes = ops.outside_process_records(&wo_id).to_vec();

    Ok(HydratedWorkOrderContext {
        wo_id: wo_id_str.to_string(),
        part_id,
        part_name,
        part_description,
        revision,
        sales_order_id,
        customer_po,
        wbs_id,
        branding,
        manufacturer,
        customer,
        outside_processes,
        materials,
        genealogy,
        mtr_attachment_ids,
        remnant_ids,
    })
}

/// The plant's name as the record holds it, for documents read outside the company.
fn plant_label(db: &TenantDb, plant: &PlantId) -> String {
    db.with_reader(|conn| Ok(MasterStore::get::<PlantRecord>(conn, plant.as_str())?.map(|s| s.data)))
        .ok()
        .flatten()
        .map(|p| p.name)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| plant.as_str().to_string())
}

fn collect_wo_inspections(
    qe: &QualityEngine,
    actor: &Actor,
    wo_id: &str,
) -> Vec<InspectionRecord> {
    let mut records: Vec<InspectionRecord> = qe
        .inspections()
        .values()
        .filter(|rec| actor.can_access_scope(&rec.company, Some(&rec.plant)))
        .filter(|rec| rec.work_order_id.as_deref() == Some(wo_id))
        .filter(|rec| !rec.measurements.is_empty() || !rec.evaluated_results.is_empty())
        .cloned()
        .collect();
    records.sort_by(|a, b| a.inspected_at.cmp(&b.inspected_at).then(a.id.cmp(&b.id)));
    records
}

fn enforce_wo_coc_readiness(qe: &QualityEngine, wo_id: &str) -> DocsResult<()> {
    match qe.validate_coc_readiness(wo_id) {
        Ok(_) => Ok(()),
        Err(err) => {
            let msg = err.to_string();
            let code = if msg.contains("COC_INSPECTION_FAILED") {
                "COC_INSPECTION_FAILED"
            } else {
                "COC_EVIDENCE_MISSING"
            };
            Err(DocsError::Unprocessable {
                code,
                message: msg,
                details: Some(json!({ "work_order_id": wo_id })),
            })
        }
    }
}

fn detect_balloon_unit(label: &str) -> String {
    let lower = label.to_ascii_lowercase();
    if lower.contains("µm") || lower.contains("μm") {
        return "um".to_string();
    }
    if lower.contains('°') {
        return "deg".to_string();
    }
    for raw_tok in lower.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';')) {
        let tok = raw_tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if tok.is_empty() {
            continue;
        }
        if tok == "mm"
            || (tok.ends_with("mm")
                && tok[..tok.len() - 2]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_digit()))
        {
            return "mm".to_string();
        }
        if tok == "cm"
            || (tok.ends_with("cm")
                && tok[..tok.len() - 2]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_digit()))
        {
            return "cm".to_string();
        }
        if tok == "um"
            || (tok.ends_with("um")
                && tok[..tok.len() - 2]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_digit()))
        {
            return "um".to_string();
        }
        if tok == "in" || tok == "inch" || tok == "inches" {
            return "in".to_string();
        }
        if tok == "deg" || tok == "degree" || tok == "degrees" {
            return "deg".to_string();
        }
    }
    "mm".to_string()
}

fn extract_unsigned_decimals(text: &str) -> Vec<(usize, usize, Decimal)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut seen_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.'
                    && !seen_dot
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_digit()
                {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(val) = Decimal::from_str(&text[start..i]) {
                out.push((start, i, val));
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_balloon_dimension_spec(label: &str) -> (Decimal, Decimal, Decimal, String) {
    let unit = detect_balloon_unit(label);
    let normalized = label
        .replace('±', " +/- ")
        .replace('＋', "+")
        .replace(['−', '–'], "-");

    for sep in ["+/-", "+-"] {
        if let Some(idx) = normalized.find(sep) {
            let left = &normalized[..idx];
            let right = &normalized[idx + sep.len()..];
            let right_nums = extract_unsigned_decimals(right);
            if let Some((_, _, tol)) = right_nums.first().copied() {
                let left_nums = extract_unsigned_decimals(left);
                let nominal = left_nums.last().map(|(_, _, v)| *v).unwrap_or(Decimal::ZERO);
                return (nominal, tol.abs(), tol.abs(), unit);
            }
        }
    }

    for (slash_idx, _) in normalized.match_indices('/') {
        let left_trim = normalized[..slash_idx].trim_end();
        let right_trim = normalized[slash_idx + 1..].trim_start();
        let left_nums = extract_unsigned_decimals(left_trim);
        let right_nums = extract_unsigned_decimals(right_trim);
        if let (Some(&(ls, le, lv)), Some(&(rs, _, rv))) = (left_nums.last(), right_nums.first())
            && le == left_trim.len()
            && ls > 0
            && rs > 0
        {
            let left_sign = left_trim.as_bytes()[ls - 1];
            let right_sign = right_trim.as_bytes()[rs - 1];
            let right_prefix_clean = right_trim[..rs - 1].trim().is_empty();
            if right_prefix_clean
                && ((left_sign == b'+' && right_sign == b'-')
                    || (left_sign == b'-' && right_sign == b'+'))
            {
                let (tol_plus, tol_minus) = if left_sign == b'+' {
                    (lv.abs(), rv.abs())
                } else {
                    (rv.abs(), lv.abs())
                };
                let before_tol = &left_trim[..ls - 1];
                let nominal = extract_unsigned_decimals(before_tol)
                    .last()
                    .map(|(_, _, v)| *v)
                    .unwrap_or(Decimal::ZERO);
                return (nominal, tol_plus, tol_minus, unit);
            }
        }
    }

    let nums = extract_unsigned_decimals(&normalized);
    let nominal = nums.first().map(|(_, _, v)| *v).unwrap_or(Decimal::ZERO);
    (nominal, Decimal::ZERO, Decimal::ZERO, unit)
}

fn collect_wo_drawing_balloons(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    wo_id: Option<&str>,
) -> Vec<(TenantFileRow, DrawingBalloonRow)> {
    let mut files: Vec<TenantFileRow> = Vec::new();
    let mut seen_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut push_file = |row: TenantFileRow| {
        if row.company == *company && seen_file_ids.insert(row.file_id.clone()) {
            files.push(row);
        }
    };

    if !part_id.trim().is_empty() {
        for row in collect_entity_tenant_files(db, company, None, part_id.trim()) {
            push_file(row);
        }
    }
    if let Some(wid) = wo_id.map(str::trim).filter(|s| !s.is_empty()) {
        for row in collect_entity_tenant_files(db, company, Some("work_order"), wid) {
            push_file(row);
        }
        for row in collect_entity_tenant_files(db, company, None, wid) {
            push_file(row);
        }
    }

    files.sort_by(|a, b| a.file_id.cmp(&b.file_id));
    let mut out: Vec<(TenantFileRow, DrawingBalloonRow)> = Vec::new();
    for file in files {
        let balloons = db
            .list_drawing_balloons(company, &file.file_id)
            .unwrap_or_default();
        for b in balloons {
            out.push((file.clone(), b));
        }
    }
    out.sort_by(|a, b| {
        a.1.balloon_no
            .cmp(&b.1.balloon_no)
            .then(a.1.page.cmp(&b.1.page))
            .then(a.1.id.cmp(&b.1.id))
    });
    out
}

fn find_plan_characteristic_for_balloon<'a>(
    qe: &'a QualityEngine,
    balloon: &DrawingBalloonRow,
) -> Option<&'a Characteristic> {
    let cid = balloon.characteristic_id.as_deref()?.trim();
    if cid.is_empty() {
        return None;
    }
    if let Some(pid) = balloon
        .plan_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(plan) = qe.plan(&InspectionPlanId(pid.to_string()))
        && let Some(ch) = plan.characteristic(cid)
    {
        return Some(ch);
    }
    for plan in qe.plans().values() {
        if let Some(ch) = plan.characteristic(cid) {
            return Some(ch);
        }
    }
    None
}

/// A ballooned drawing characteristic no inspection has measured yet.
fn balloon_to_fai_characteristic(
    file: &TenantFileRow,
    balloon: &DrawingBalloonRow,
    plan_char: Option<&Characteristic>,
) -> As9102Characteristic {
    let (nominal, tol_plus, tol_minus, unit, designator, req_desc) = match plan_char {
        Some(c) => {
            let desc = if balloon
                .label
                .to_ascii_lowercase()
                .contains(&c.name.to_ascii_lowercase())
            {
                format!("{} ({})", balloon.label.trim(), c.format_requirement_spec())
            } else {
                format!(
                    "{} — {} ({})",
                    balloon.label.trim(),
                    c.name,
                    c.format_requirement_spec()
                )
            };
            (
                c.nominal,
                c.upper_tol.abs(),
                c.lower_tol.abs(),
                c.unit.to_string(),
                c.critical.then(|| "CRITICAL".to_string()),
                desc,
            )
        }
        None => {
            let (nom, tp, tm, u) = parse_balloon_dimension_spec(&balloon.label);
            (nom, tp, tm, u, None, balloon.label.trim().to_string())
        }
    };

    As9102Characteristic {
        char_no: format!("#{}", balloon.balloon_no),
        reference_location: format!(
            "P{} ({:.0}%,{:.0}%)",
            balloon.page, balloon.x_pct, balloon.y_pct
        ),
        characteristic_designator: designator,
        requirement_description: req_desc,
        nominal,
        tolerance_plus: tol_plus,
        tolerance_minus: tol_minus,
        unit,
        measured: None,
        gauge_id: None,
        gauge_description: None,
        calibration_expiry: None,
        non_conformance_number: None,
        notes: Some(format!(
            "Drawing {} Balloon #{} (Page {})",
            file.filename, balloon.balloon_no, balloon.page
        )),
    }
}

fn build_hydrated_fai_doc(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    company: &CompanyCode,
    ctx: &HydratedWorkOrderContext,
    qe: &QualityEngine,
    inspections: &[InspectionRecord],
) -> DocsResult<As9102FaiDoc> {
    let drawing_balloons =
        collect_wo_drawing_balloons(db, company, ctx.part_id.as_str(), Some(&ctx.wo_id));
    let mut used_balloon_ids: BTreeSet<String> = BTreeSet::new();

    let mut characteristics = Vec::new();
    let mut char_counter = 0usize;

    for rec in inspections {
        let plan_opt = qe.plan(&rec.plan_id);
        for eval in &rec.evaluated_results {
            char_counter += 1;
            let plan_char = plan_opt.and_then(|p| p.characteristic(&eval.characteristic_id));
            let gauge_id = eval.gauge_id.clone().filter(|g| !g.trim().is_empty());
            let gauge = gauge_id.as_ref().and_then(|g| qe.gauge_registry().get(g));
            let tol_plus = (eval.max_limit - eval.nominal).abs();
            let tol_minus = (eval.nominal - eval.min_limit).abs();

            let matched_balloon = drawing_balloons
                .iter()
                .find(|(_, b)| {
                    !used_balloon_ids.contains(&b.id)
                        && b.characteristic_id
                            .as_deref()
                            .is_some_and(|cid| cid.eq_ignore_ascii_case(&eval.characteristic_id))
                        && b.plan_id
                            .as_deref()
                            .is_some_and(|pid| pid.eq_ignore_ascii_case(&rec.plan_id.0))
                })
                .or_else(|| {
                    drawing_balloons.iter().find(|(_, b)| {
                        !used_balloon_ids.contains(&b.id)
                            && b.characteristic_id
                                .as_deref()
                                .is_some_and(|cid| cid.eq_ignore_ascii_case(&eval.characteristic_id))
                    })
                });

            let (char_no, reference_location, requirement_description, notes) =
                if let Some((file, balloon)) = matched_balloon {
                    used_balloon_ids.insert(balloon.id.clone());
                    let ref_loc = match plan_char.and_then(|c| c.drawing_zone.as_deref()) {
                        Some(zone) if !zone.trim().is_empty() => {
                            format!("{} / P{}", zone.trim(), balloon.page)
                        }
                        _ => format!(
                            "P{} ({:.0}%,{:.0}%)",
                            balloon.page, balloon.x_pct, balloon.y_pct
                        ),
                    };
                    let req_desc = match plan_char {
                        Some(c) => format!(
                            "{} — {} ({})",
                            balloon.label.trim(),
                            c.name,
                            c.format_requirement_spec()
                        ),
                        None => format!("{} ({})", balloon.label.trim(), eval.characteristic_id),
                    };
                    (
                        format!("#{}", balloon.balloon_no),
                        ref_loc,
                        req_desc,
                        Some(format!(
                            "Drawing {} Balloon #{} (Page {})",
                            file.filename, balloon.balloon_no, balloon.page
                        )),
                    )
                } else {
                    (
                        format!("{char_counter}"),
                        plan_char
                            .and_then(|c| c.drawing_zone.clone())
                            .unwrap_or_else(|| eval.characteristic_id.clone()),
                        plan_char
                            .map(|c| format!("{} ({})", c.name, c.format_requirement_spec()))
                            .unwrap_or_else(|| eval.characteristic_id.clone()),
                        None,
                    )
                };

            characteristics.push(As9102Characteristic {
                char_no,
                reference_location,
                characteristic_designator: plan_char
                    .and_then(|c| c.critical.then(|| "CRITICAL".to_string())),
                requirement_description,
                nominal: eval.nominal,
                tolerance_plus: tol_plus,
                tolerance_minus: tol_minus,
                unit: eval.measured_in_plan_unit.unit.to_string(),
                measured: Some(eval.measured_in_plan_unit.value),
                gauge_id,
                gauge_description: gauge.map(|g| format!("{} (S/N {})", g.name, g.serial_no)),
                calibration_expiry: gauge.map(|g| g.calibration_due_date),
                non_conformance_number: None,
                notes,
            });
        }
    }

    if characteristics.is_empty() {
        return Err(DocsError::Unprocessable {
            code: "COC_EVIDENCE_MISSING",
            message: format!(
                "COC_EVIDENCE_MISSING: zero physical QA inspection measurements recorded for work order '{}'; cannot generate AS9102 FAI report",
                ctx.wo_id
            ),
            details: Some(json!({
                "work_order_id": ctx.wo_id,
                "physical_inspection_count": 0,
            })),
        });
    }

    let latest = inspections
        .last()
        .expect("inspections checked non-empty above");

    for (file, balloon) in &drawing_balloons {
        if used_balloon_ids.contains(&balloon.id) {
            continue;
        }
        let plan_char = find_plan_characteristic_for_balloon(qe, balloon);
        characteristics.push(balloon_to_fai_characteristic(file, balloon, plan_char));
    }

    let special_processes: Vec<As9102SpecialProcessRecord> = ctx
        .outside_processes
        .iter()
        .map(|op| As9102SpecialProcessRecord {
            process_name: format!("Outside Process Op {}", op.seq),
            specification_number: None,
            processor_name: vendor_label(db, &op.vendor_id),
            certificate_number: op.cert_ref.clone().filter(|c| !c.trim().is_empty()),
            customer_approved_processor: None,
        })
        .collect();

    let inspector = resolve_actor_id_label_opt(caller, &latest.inspector_id);
    let drawing = part_drawing(db, company, ctx.part_id.as_str());
    Ok(As9102FaiDoc {
        branding: ctx.branding.clone(),
        customer: ctx.customer.clone(),
        inspection_date: latest.inspected_at,
        inspector_name: inspector.clone(),
        form1: As9102Form1 {
            fai_report_number: format!("FAI-{}", ctx.wo_id),
            part_number: ctx.part_id.as_str().to_string(),
            part_name: ctx.part_name.clone(),
            serial_number: latest.serial_no.as_ref().map(|s| s.as_str().to_string()),
            part_revision_level: ctx.revision.as_str().to_string(),
            drawing_number: drawing.as_ref().and_then(|d| d.doc_number.clone()),
            drawing_revision_level: drawing.as_ref().and_then(|d| d.revision.clone()),
            additional_changes: None,
            manufacturing_process_ref: ctx.wo_id.clone(),
            supplier_code: None,
            purchase_order_number: ctx.customer_po.clone(),
            detail_or_assembly: if part_has_bom(db, company, ctx.part_id.as_str()) {
                "Assembly".to_string()
            } else {
                "Detail".to_string()
            },
            full_or_partial_fai: "Full FAI".to_string(),
            reason_for_fai: None,
            sub_assemblies: Vec::new(),
            prepared_by: inspector,
            prepared_date: latest.inspected_at,
            reviewed_by: None,
            reviewed_date: None,
            customer_approval: None,
            customer_approval_date: None,
        },
        form2: As9102Form2 {
            materials: ctx.materials.clone(),
            special_processes,
            functional_tests: Vec::new(),
            comments: Vec::new(),
        },
        form3_characteristics: characteristics,
        page_size_a4: false,
    })
}

fn build_hydrated_coc_doc(
    caller: DocsCaller<'_>,
    ctx: &HydratedWorkOrderContext,
    inspections: Vec<InspectionRecord>,
) -> DocsResult<CertificateOfConformanceData> {
    let latest = inspections.last().ok_or_else(|| DocsError::Unprocessable {
        code: "COC_EVIDENCE_MISSING",
        message: format!(
            "No inspection with measurements is recorded for work order '{}'.",
            ctx.wo_id
        ),
        details: Some(json!({ "work_order_id": ctx.wo_id })),
    })?;
    let serial_no = latest.serial_no.clone();
    let inspector_name = resolve_actor_id_label_opt(caller, &latest.inspector_id);
    let signed_date = latest.inspected_at;

    Ok(CertificateOfConformanceData {
        certificate_id: format!("COC-{}", ctx.wo_id),
        issue_date: Utc::now().date_naive(),
        serial_no,
        part_id: ctx.part_id.clone(),
        part_description: ctx.part_description.clone(),
        revision: ctx.revision.clone(),
        work_order_id: ctx.wo_id.clone(),
        sales_order_id: ctx.sales_order_id.clone(),
        customer_po: ctx.customer_po.clone(),
        wbs_id: ctx.wbs_id.clone(),
        manufacturer: ctx.manufacturer.clone(),
        customer: ctx.customer.clone(),
        as_built_genealogy: ctx.genealogy.clone(),
        inspections,
        conformance_statement: format!(
            "{} certifies that Part {} Rev {} produced under Work Order {} was manufactured, inspected, and tested in accordance with applicable drawings and specifications based on recorded physical inspection evidence.",
            ctx.branding.legal_name,
            ctx.part_id.as_str(),
            ctx.revision.as_str(),
            ctx.wo_id
        ),
        qa_sign_off: QaSignOff {
            qa_engineer_name: None,
            qa_title: None,
            inspector_name,
            signed_date,
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        page_size_a4: true,
    })
}

/// The released drawing on file for the part, else any drawing for it with a document number.
fn part_drawing(db: &TenantDb, company: &CompanyCode, part_id: &str) -> Option<TenantFileRow> {
    let mut drawings: Vec<TenantFileRow> = collect_entity_tenant_files(db, company, None, part_id)
        .into_iter()
        .filter(|f| is_cad_or_drawing_file(f))
        .filter(|f| f.doc_number.as_deref().is_some_and(|n| !n.trim().is_empty()))
        .collect();
    drawings.sort_by_key(|f| is_blocked_pdm_state(&f.pdm_state));
    drawings.into_iter().next()
}

fn part_has_bom(db: &TenantDb, company: &CompanyCode, part_id: &str) -> bool {
    db.with_reader(|conn| {
        MasterStore::list::<BomRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                limit: Some(500),
                ..Default::default()
            },
        )
    })
    .map(|page| {
        page.items
            .iter()
            .any(|b| b.data.parent_item_id.as_str() == part_id)
    })
    .unwrap_or(false)
}

fn vendor_label(db: &TenantDb, vendor_id: &str) -> String {
    db.with_reader(|conn| Ok(MasterStore::get::<VendorRecord>(conn, vendor_id)?.map(|s| s.data)))
        .ok()
        .flatten()
        .map(|v| v.name)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| vendor_id.to_string())
}

pub fn render_work_order_fai(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    wo_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let ctx = hydrate_wo_context(db, caller.actor, &company, wo_id)?;
    let qe = hydrate_quality_engine(db, &company, "docs-fai")
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    let inspections = collect_wo_inspections(&qe, caller.actor, wo_id);
    let fai_doc = build_hydrated_fai_doc(db, caller, &company, &ctx, &qe, &inspections)?;
    let bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| DocsError::Validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("fai-{wo_id}")))
}

pub fn render_work_order_coc(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    wo_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let ctx = hydrate_wo_context(db, caller.actor, &company, wo_id)?;
    let qe = hydrate_quality_engine(db, &company, "docs-coc")
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    enforce_wo_coc_readiness(&qe, wo_id)?;
    let inspections = collect_wo_inspections(&qe, caller.actor, wo_id);
    let coc = build_hydrated_coc_doc(caller, &ctx, inspections)?;
    validate_coc(&coc)?;
    let bytes = render_coc_pdf(&coc)
        .map_err(|e| DocsError::Validation(format!("CoC PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("coc-{wo_id}")))
}

pub fn render_work_order_cert_packet(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    wo_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let ctx = hydrate_wo_context(db, caller.actor, &company, wo_id)?;
    let qe = hydrate_quality_engine(db, &company, "docs-packet")
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    enforce_wo_coc_readiness(&qe, wo_id)?;
    let inspections = collect_wo_inspections(&qe, caller.actor, wo_id);

    let coc = build_hydrated_coc_doc(caller, &ctx, inspections.clone())?;
    validate_coc(&coc)?;
    let coc_bytes = render_coc_pdf(&coc)
        .map_err(|e| DocsError::Validation(format!("CoC PDF rendering failed: {e}")))?;

    let fai_doc = build_hydrated_fai_doc(db, caller, &company, &ctx, &qe, &inspections)?;
    let fai_bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| DocsError::Validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;

    let mut rendered_pdfs = vec![coc_bytes, fai_bytes];
    let mut seen_attachment_hashes: BTreeSet<String> = BTreeSet::new();

    let mut collected_files: Vec<TenantFileRow> = Vec::new();
    let mut seen_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut push_file = |row: TenantFileRow| {
        if row.company == company && seen_file_ids.insert(row.file_id.clone()) {
            collected_files.push(row);
        }
    };

    for row in collect_entity_tenant_files(db, &company, Some("work_order"), &ctx.wo_id) {
        push_file(row);
    }
    for row in collect_entity_tenant_files(db, &company, None, &ctx.wo_id) {
        push_file(row);
    }
    for row in collect_entity_tenant_files(db, &company, None, ctx.part_id.as_str()) {
        push_file(row);
    }
    for rem_id in &ctx.remnant_ids {
        for row in collect_entity_tenant_files(db, &company, None, rem_id) {
            push_file(row);
        }
    }
    let mut extra_att_ids: Vec<String> = ctx.mtr_attachment_ids.clone();
    for op in &ctx.outside_processes {
        if let Some(ref cert_ref) = op.cert_ref
            && !cert_ref.trim().is_empty()
        {
            if !extra_att_ids.contains(cert_ref) {
                extra_att_ids.push(cert_ref.clone());
            }
            for row in collect_entity_tenant_files(db, &company, None, cert_ref) {
                push_file(row);
            }
        }
        if let Some(ref po_ref) = op.po_ref
            && !po_ref.trim().is_empty()
        {
            for row in collect_entity_tenant_files(db, &company, None, po_ref) {
                push_file(row);
            }
        }
    }

    let files_to_gate: Vec<&TenantFileRow> = collected_files
        .iter()
        .filter(|row| {
            if query.include_drawings {
                is_cad_or_drawing_file(row)
            } else {
                let directly_linked_to_wo = row
                    .linked_entity_kind
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case("work_order"))
                    || row.linked_entity_id.as_deref() == Some(ctx.wo_id.as_str());
                (is_pdf_tenant_file(row) || directly_linked_to_wo) && is_cad_or_drawing_file(row)
            }
        })
        .collect();
    enforce_pdm_release_policy(&files_to_gate, query.internal_draft_preview, false)?;

    for row in &collected_files {
        if is_pdf_tenant_file(row)
            && let Some(bytes) = read_tenant_file_bytes(tenant_dir, row)
        {
            push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
        }
    }

    if !extra_att_ids.is_empty() {
        let mut ws_cache = None;
        for att_id in &extra_att_ids {
            let trimmed = att_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(bytes) = resolve_attachment_pdf_bytes(
                db,
                tenant_dir,
                &company,
                &mut ws_cache,
                trimmed,
                query.internal_draft_preview,
                false,
            )? {
                push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
            }
        }
    }

    let slices: Vec<&[u8]> = rendered_pdfs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdf_bytes(&slices)
        .map_err(|e| DocsError::Validation(format!("merging cert packet PDFs failed: {e}")))?;
    Ok(pdf_artifact(merged, &format!("cert-packet-{wo_id}")))
}

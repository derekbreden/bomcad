//! AS9102 First Article Inspection, Certificate of Conformance, and merged Cert Packets.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use bomcad_docs_pdf::{
    As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2, As9102MaterialRecord,
    As9102SpecialProcessRecord, AsBuiltComponentLot, CertificateOfConformanceData, PartyAddress,
    QaSignOff, merge_pdf_bytes, render_as9102_fai_pdf, render_coc_pdf, validate_coc_doc,
};
use bomcad_erp_core::{
    Actor, CompanyBranding, CompanyCode, EventFilter, EventStore, PartId, PlantId, Qty, Revision, Unit,
    WbsId,
};
use bomcad_ledger::{RemnantLedger, StockEventPayload};
use bomcad_master::{
    BomRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, SalesOrderRecord, VendorRecord,
    WorkOrderRecord,
};
use bomcad_ops::{OpsEngine, OutsideProcessRecord, WorkOrderId};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use bomcad_quality::service::hydrate_quality_engine;
use bomcad_quality::service::certification::{DrawingCheck, InspectionOrder, InspectionSheet};
use bomcad_quality::QualityEngine;
use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, collect_entity_tenant_files,
    company_branding_from_master, enforce_pdm_release_policy, is_blocked_pdm_state,
    is_cad_or_drawing_file, is_pdf_tenant_file, party_from_branding, party_from_postal_address,
    pdf_artifact, plant_name, push_unique_pdf, read_tenant_file_bytes, resolve_actor_id_label_opt,
    resolve_and_enforce_read, resolve_attachment_pdf_bytes,
};

struct HydratedWorkOrderContext {
    wo_id: String,
    plant: PlantId,
    on_hold: bool,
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
            (Some(o), Some(m)) if m.company == *company => (
                m.plant_id.clone(),
                m.item_id.clone(),
                m.revision.clone(),
                m.sales_order_id.clone(),
                o.wbs_id.clone().or_else(|| m.wbs_id.clone()),
            ),
            (Some(o), _) => (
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
                supplier_or_plant: plant_name(db, &rec.plant)
                    .unwrap_or_else(|| rec.plant.as_str().to_string()),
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
                supplier_or_plant: plant_name(db, &src_plant)
                    .unwrap_or_else(|| src_plant.as_str().to_string()),
                quantity: Qty::new(p.base_qty.abs(), p.base_unit),
            });
        }
    }

    let outside_processes = ops.outside_process_records(&wo_id).to_vec();

    Ok(HydratedWorkOrderContext {
        wo_id: wo_id_str.to_string(),
        plant,
        on_hold: ops.on_quality_hold(&wo_id) || ops.eco_hold_for(&wo_id).is_some()
            || master_wo.as_ref().is_some_and(|wo| wo.status == bomcad_master::WorkOrderStatus::OnHold),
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

fn inspection_sheet(
    db: &TenantDb,
    company: &CompanyCode,
    ctx: &HydratedWorkOrderContext,
    qe: &QualityEngine,
) -> DocsResult<InspectionSheet> {
    Ok(InspectionSheet::read(db, qe, InspectionOrder {
        id: &ctx.wo_id,
        company,
        plant: &ctx.plant,
        part: &ctx.part_id,
        revision: &ctx.revision,
        on_hold: ctx.on_hold,
    })?)
}

fn unmeasured(check: &DrawingCheck, drawing: Option<&TenantFileRow>) -> As9102Characteristic {
    let b = &check.balloon;
    let ch = check.characteristic.as_ref();
    As9102Characteristic {
        char_no: format!("#{}", b.balloon_no),
        reference_location: format!("Page {}", b.page),
        characteristic_designator: ch.filter(|c| c.critical).map(|_| "CRITICAL".into()),
        requirement_description: b.label.clone(),
        nominal: ch.map(|c| c.nominal).unwrap_or_default(),
        tolerance_plus: ch.map(|c| c.upper_tol.abs()).unwrap_or_default(),
        tolerance_minus: ch.map(|c| c.lower_tol.abs()).unwrap_or_default(),
        unit: ch.map(|c| c.unit.to_string()).unwrap_or_default(),
        measured: None,
        gauge_id: None,
        gauge_description: None,
        calibration_expiry: None,
        non_conformance_number: None,
        notes: drawing_reference(check, drawing),
    }
}

fn drawing_reference(check: &DrawingCheck, drawing: Option<&TenantFileRow>) -> Option<String> {
    if drawing.is_some_and(|f| f.file_id == check.balloon.file_id) {
        None
    } else {
        Some(check.filename.clone())
    }
}

fn build_hydrated_fai_doc(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    company: &CompanyCode,
    ctx: &HydratedWorkOrderContext,
    qe: &QualityEngine,
    sheet: &InspectionSheet,
) -> DocsResult<As9102FaiDoc> {
    let drawing = part_drawing(db, company, ctx);
    let inspections = &sheet.inspections;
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

            let matched = sheet.drawing.iter().find(|check| check.matches(rec, eval));
            let (char_no, reference_location, requirement_description, notes) =
                if let Some(check) = matched {
                    let balloon = &check.balloon;
                    used_balloon_ids.insert(balloon.id.clone());
                    (
                        format!("#{}", balloon.balloon_no),
                        format!("Page {}", balloon.page),
                        balloon.label.clone(),
                        drawing_reference(check, drawing.as_ref()),
                    )
                } else {
                    (
                        char_counter.to_string(),
                        plan_char.and_then(|c| c.drawing_zone.clone())
                            .unwrap_or_else(|| eval.characteristic_id.clone()),
                        plan_char.map(|c| c.name.clone())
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
                "Record measurements for {} before printing a first article inspection.",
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

    characteristics.extend(sheet.drawing.iter()
        .filter(|c| !used_balloon_ids.contains(&c.balloon.id))
        .map(|check| unmeasured(check, drawing.as_ref())));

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
            full_or_partial_fai: if sheet.blocked.is_some() || characteristics.iter().any(|c| c.measured.is_none()) {
                "Partial FAI".to_string()
            } else {
                "Full FAI".to_string()
            },
            reason_for_fai: sheet.blocked.as_ref().map(|(_, reason)| reason.clone()),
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
    sheet: &InspectionSheet,
) -> DocsResult<CertificateOfConformanceData> {
    if let Some((code, message)) = &sheet.blocked {
        return Err(DocsError::Unprocessable {
            code,
            message: message.clone(),
            details: Some(json!({ "work_order_id": ctx.wo_id })),
        });
    }
    let latest = sheet.inspections.last().ok_or_else(|| DocsError::Unprocessable {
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
        inspections: sheet.inspections.clone(),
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

fn part_drawing(db: &TenantDb, company: &CompanyCode, ctx: &HydratedWorkOrderContext) -> Option<TenantFileRow> {
    collect_entity_tenant_files(db, company, None, ctx.part_id.as_str())
        .into_iter()
        .filter(|f| is_cad_or_drawing_file(f))
        .filter(|f| f.doc_number.as_deref().is_some_and(|n| !n.trim().is_empty()))
        .filter(|f| f.revision.as_deref().is_none_or(|rev| rev.is_empty() || rev == ctx.revision.as_str()))
        .min_by_key(|f| (is_blocked_pdm_state(&f.pdm_state), !is_pdf_tenant_file(f)))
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
    let sheet = inspection_sheet(db, &company, &ctx, &qe)?;
    let fai_doc = build_hydrated_fai_doc(db, caller, &company, &ctx, &qe, &sheet)?;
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
    let sheet = inspection_sheet(db, &company, &ctx, &qe)?;
    let coc = build_hydrated_coc_doc(caller, &ctx, &sheet)?;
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
    let sheet = inspection_sheet(db, &company, &ctx, &qe)?;

    let coc = build_hydrated_coc_doc(caller, &ctx, &sheet)?;
    validate_coc(&coc)?;
    let coc_bytes = render_coc_pdf(&coc)
        .map_err(|e| DocsError::Validation(format!("CoC PDF rendering failed: {e}")))?;

    let fai_doc = build_hydrated_fai_doc(db, caller, &company, &ctx, &qe, &sheet)?;
    let fai_bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| DocsError::Validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;

    let mut rendered_pdfs = vec![coc_bytes, fai_bytes];
    let mut seen_attachment_hashes: BTreeSet<String> = BTreeSet::new();

    let mut collected_files: Vec<TenantFileRow> = Vec::new();
    let mut seen_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut push_file = |row: TenantFileRow| {
        if row.company == company
            && !(is_cad_or_drawing_file(&row) && row.revision.as_deref()
                .is_some_and(|rev| !rev.is_empty() && rev != ctx.revision.as_str()))
            && seen_file_ids.insert(row.file_id.clone()) {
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

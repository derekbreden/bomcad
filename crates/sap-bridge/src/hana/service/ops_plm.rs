//! SAP HANA Operations (WM/PM/QM) and Engineering PLM (ECM blast radius, DMS packets, AUSP
//! classifications, `MARC.MMSTA` order validation, and cross-plant `REVLV` drift detection).

use std::collections::{BTreeMap, BTreeSet};

use bomcad_ecm::{
    GeometryDelta, ManufacturingProcessKind,
    sap_plm::{
        AenrChangeMaster, AeoiObjectLink, ClassificationAttribute, ClassificationProfile,
        DmsDocumentLink, PlantOrderAction, PlantRevisionSnapshot, SapOpenWorkOrder,
        SapOrderReservation, T141StatusRule, analyze_aenr_cutover_blast_radius,
        build_supplier_document_packet, detect_cross_plant_revlv_drift,
        filter_supplier_releasable_docs, validate_plant_material_status_for_action,
    },
};
use bomcad_erp_core::{Currency, PartId, PlantId};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hana::service::{
    HanaServiceError, HanaServiceResult, load_latest_run, load_projection, parse_optional_date,
};
use crate::hana::{
    HanaBasisOrgProjection, HanaEngineeringPlmProjection, HanaInventoryMmbeProjection,
    HanaMrpBomProjection, HanaOpsWmPmQmProjection, HanaSandboxStore, domain_keys,
    strip_alpha_zeros,
};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct OpsWmPmQmQuery {
    #[serde(default)]
    pub plant: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ValidatePlantOrderRequest {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub order_type: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

/// Returns warehouse bins (WM), maintenance equipment and outages (PM), quality notifications and
/// inspection lots (QM), open purchase requisitions, planned orders, and PIR forecasts.
pub fn get_ops_wm_pm_qm(db: &TenantDb, query: &OpsWmPmQmQuery) -> HanaServiceResult<Value> {
    let _run = load_latest_run(db)?;
    let ops: HanaOpsWmPmQmProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::OPS_WM_PM_QM)?
            .unwrap_or_default();
    let mrp: HanaMrpBomProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::MRP_BOM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let inv: HanaInventoryMmbeProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::INVENTORY_MMBE)
            .ok()
            .flatten()
            .unwrap_or_default();

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let wm_bins: Vec<_> = ops
        .wm_quants
        .iter()
        .filter(|q| plant_filter.is_none_or(|p| q.werks == p))
        .cloned()
        .collect();
    let pm_equipment: Vec<_> = ops
        .equipment
        .iter()
        .filter(|e| plant_filter.is_none_or(|p| e.werks == p))
        .cloned()
        .collect();
    let pm_outages: Vec<_> = ops
        .maintenance_orders
        .iter()
        .filter(|m| plant_filter.is_none_or(|p| m.werks == p))
        .cloned()
        .collect();
    let qm_notifications: Vec<_> = ops
        .quality_notifications
        .iter()
        .filter(|n| plant_filter.is_none_or(|p| n.werks == p))
        .cloned()
        .collect();
    let inspection_lots: Vec<_> = inv
        .inspection_lots
        .iter()
        .filter(|l| plant_filter.is_none_or(|p| l.werks == p))
        .cloned()
        .collect();
    let open_prs: Vec<_> = mrp
        .purchase_requisitions
        .iter()
        .filter(|pr| !pr.is_closed_or_deleted && pr.open_qty > Decimal::ZERO)
        .filter(|pr| plant_filter.is_none_or(|p| pr.werks == p))
        .cloned()
        .collect();
    let planned_orders: Vec<_> = mrp
        .planned_orders
        .iter()
        .filter(|pl| pl.qty > Decimal::ZERO)
        .filter(|pl| plant_filter.is_none_or(|p| pl.werks == p))
        .cloned()
        .collect();
    let forecast_pirs: Vec<_> = mrp
        .pir_forecasts
        .iter()
        .filter(|f| f.active && f.open_qty > Decimal::ZERO)
        .filter(|f| plant_filter.is_none_or(|p| f.werks == p))
        .cloned()
        .collect();

    Ok(json!({
        "plant": plant_filter,
        "wm_bins": wm_bins,
        "warehouse_bins": wm_bins,
        "pm_equipment": pm_equipment,
        "pm_outages": pm_outages,
        "maintenance_orders": pm_outages,
        "qm_notifications": qm_notifications,
        "quality_notifications": qm_notifications,
        "inspection_lots": inspection_lots,
        "open_prs": open_prs,
        "planned_orders": planned_orders,
        "forecast_pirs": forecast_pirs,
    }))
}

fn convert_t141_rules(plm: &HanaEngineeringPlmProjection) -> Vec<T141StatusRule> {
    if plm.plant_status_rules.is_empty() {
        return T141StatusRule::standard_sap_defaults();
    }
    plm.plant_status_rules
        .iter()
        .map(|r| T141StatusRule {
            status_code: r.mmsta.clone(),
            description: r.description.clone(),
            block_purchasing: r.blocks_procurement,
            block_production: r.blocks_production,
            block_bom: r.blocks_bom,
            block_mrp: r.blocks_procurement && r.blocks_production,
            warn_purchasing: !r.blocks_procurement && r.blocks_production,
            warn_production: false,
        })
        .collect()
}

/// Computes AENR/AEOI cutover blast-radius reports, DMS supplier-releasable document packets,
/// classification profiles with `MARA.ZZ_*` extensions, quality notifications, and cross-plant
/// `MARC.REVLV` drift findings.
pub fn get_engineering_plm(db: &TenantDb) -> HanaServiceResult<Value> {
    let run = load_latest_run(db)?;
    let plm: HanaEngineeringPlmProjection = load_projection(db, domain_keys::ENGINEERING_PLM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection(db, domain_keys::MRP_BOM)?;
    let basis: HanaBasisOrgProjection = load_projection(db, domain_keys::BASIS_ORG)?;
    let ops_opt: Option<HanaOpsWmPmQmProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::OPS_WM_PM_QM)
            .ok()
            .flatten();

    let mut std_cost_map: BTreeMap<(String, String), (Decimal, Currency)> = BTreeMap::new();
    for pm in &mrp_proj.plant_materials {
        if pm.standard_unit_cost > Decimal::ZERO {
            std_cost_map.insert(
                (pm.matnr.clone(), pm.werks.clone()),
                (pm.standard_unit_cost, pm.valuation_currency),
            );
        }
    }
    let mbew_recs = HanaSandboxStore::list_lineage_for_table(db, "MBEW").unwrap_or_default();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
        ) {
            let key = (strip_alpha_zeros(mat), bwkey.trim().to_string());
            if std_cost_map.contains_key(&key) {
                continue;
            }
            let vprsv = rec
                .raw_columns
                .get("VPRSV")
                .map(|s| s.trim())
                .unwrap_or("S");
            let raw_price_str = if vprsv.eq_ignore_ascii_case("V") {
                rec.raw_columns
                    .get("VERPR")
                    .or_else(|| rec.raw_columns.get("STPRS"))
            } else {
                rec.raw_columns
                    .get("STPRS")
                    .or_else(|| rec.raw_columns.get("VERPR"))
            };
            if let Some(price_s) = raw_price_str
                && let Ok(raw_cost) = price_s.trim().parse::<Decimal>()
            {
                let peinh = rec
                    .raw_columns
                    .get("PEINH")
                    .and_then(|p| p.trim().parse::<Decimal>().ok())
                    .filter(|p| *p > Decimal::ZERO)
                    .unwrap_or(Decimal::ONE);
                let ccy = rec
                    .raw_columns
                    .get("WAERS")
                    .and_then(|w| Currency::new(w).ok())
                    .or_else(|| {
                        basis
                            .topology
                            .company_for_plant(bwkey.trim())
                            .map(|co| basis.topology.currency_for_company(&co))
                    })
                    .unwrap_or(basis.group_currency);
                let currdec = basis
                    .tcurx
                    .get(ccy.as_str())
                    .copied()
                    .unwrap_or(ccy.minor_units() as u8);
                let scale = bomcad_erp_core::tcurx_scale_factor(currdec);
                let unit_cost = ((raw_cost * scale) / peinh).round_dp(u32::from(currdec));
                std_cost_map.insert(key, (unit_cost, ccy));
            }
        }
    }

    let mara_recs = HanaSandboxStore::list_lineage_for_table(db, "MARA").unwrap_or_default();
    let mut mara_zz: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for rec in &mara_recs {
        if !rec.zz_extensions.is_empty() {
            mara_zz.insert(rec.entity_id.clone(), rec.zz_extensions.clone());
        }
    }

    let default_plant = basis
        .topology
        .plants
        .keys()
        .next()
        .map(|p| p.0.clone())
        .unwrap_or_default();

    // AENR / AEOI cutover blast-radius reports.
    let mut blast_radius_reports = Vec::new();
    for cm in &plm.change_masters {
        let primary_obj = cm
            .objects
            .iter()
            .find(|o| o.object_type.eq_ignore_ascii_case("MARA") || o.object_type == "41")
            .or_else(|| cm.objects.first());
        let Some(primary_obj) = primary_obj else {
            continue;
        };
        let primary_part = primary_obj.object_key.clone();
        let from_rev = primary_obj.from_rev.clone();
        let to_rev = primary_obj.to_rev.clone();

        let matching_wo = plm
            .production_orders
            .iter()
            .find(|w| !w.is_closed_or_deleted && w.matnr == primary_part)
            .or_else(|| plm.production_orders.iter().find(|w| w.matnr == primary_part));
        let plant = matching_wo
            .map(|w| w.werks.clone())
            .or_else(|| {
                mrp_proj
                    .plant_materials
                    .iter()
                    .find(|m| m.matnr == primary_part)
                    .map(|m| m.werks.clone())
            })
            .unwrap_or_else(|| default_plant.clone());
        let plant_ccy = basis
            .topology
            .company_for_plant(&plant)
            .map(|co| basis.topology.currency_for_company(&co))
            .unwrap_or(basis.group_currency);
        let (wip_unit_cost, ccy) = std_cost_map
            .get(&(primary_part.clone(), plant.clone()))
            .copied()
            .unwrap_or((Decimal::ZERO, plant_ccy));

        let replacement_blank_unit_cost = matching_wo
            .and_then(|wo| {
                wo.reservations.iter().find_map(|r| {
                    std_cost_map
                        .get(&(r.matnr.clone(), wo.werks.clone()))
                        .map(|(c, _)| *c)
                })
            })
            .or_else(|| {
                mrp_proj
                    .bom_edges
                    .iter()
                    .filter(|e| e.parent_matnr == primary_part && e.werks == plant)
                    .find_map(|e| {
                        std_cost_map
                            .get(&(e.child_matnr.clone(), plant.clone()))
                            .map(|(c, _)| *c)
                    })
            })
            .unwrap_or(Decimal::ZERO);

        let datuv = cm.datuv.unwrap_or(run.as_of_date);
        let old_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_to.is_some_and(|vt| vt < datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));
        let new_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_from.is_some_and(|vf| vf >= datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));

        let aenr = AenrChangeMaster {
            aennr: cm.aennr.clone(),
            datuv,
            aenst: cm.aenst.clone(),
            rlkey: cm.released,
            description: cm.description.clone(),
            primary_part_id: PartId::from(primary_part.as_str()),
            plant: PlantId::from(plant.as_str()),
            from_rev,
            to_rev,
            process_kind: ManufacturingProcessKind::SubtractiveCnc,
            currency: ccy,
            wip_unit_cost,
            replacement_blank_unit_cost,
        };

        let aeoi: Vec<AeoiObjectLink> = cm
            .objects
            .iter()
            .map(|o| {
                let is_bom = o.object_type.eq_ignore_ascii_case("STPO") || o.object_type == "02";
                AeoiObjectLink {
                    aennr: cm.aennr.clone(),
                    object_type: o.object_type.clone(),
                    object_id: o.object_key.clone(),
                    old_component: if is_bom { old_bom_comp.clone() } else { None },
                    new_component: if is_bom { new_bom_comp.clone() } else { None },
                    from_rev: Some(o.from_rev.clone()),
                    to_rev: Some(o.to_rev.clone()),
                }
            })
            .collect();

        let geom_delta = GeometryDelta {
            shape_changed: cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO,
            same_count: 0,
            remeshed_count: 0,
            moved_count: 0,
            changed_count: if cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO {
                1
            } else {
                0
            },
            added_count: 0,
            removed_count: 0,
            changed_solids: vec![primary_part.clone()],
            moved_solids: Vec::new(),
            added_solids: Vec::new(),
            removed_solids: Vec::new(),
            remeshed_solids: Vec::new(),
            added_mm3: Some(cm.added_mm3.to_f64().unwrap_or(0.0)),
            removed_mm3: Some(cm.removed_mm3.to_f64().unwrap_or(0.0)),
            precision_mm3: 0.01,
            surface_moved_mm: 0.0,
            moved_mm: 0.0,
            mesh_mm: 0.0,
            size_before: None,
            size_after: None,
            summary_text: cm.description.clone(),
            solids: Vec::new(),
            computed_solids: 1,
            compare_ms: 0.0,
        };

        let parent_assemblies_of_part: BTreeSet<String> = mrp_proj
            .bom_edges
            .iter()
            .filter(|e| e.child_matnr == primary_part)
            .map(|e| e.parent_matnr.clone())
            .collect();

        let mut open_wos = Vec::new();
        let mut resb = Vec::new();
        for wo in &plm.production_orders {
            if wo.is_closed_or_deleted {
                continue;
            }
            let wo_impacted = wo.matnr == primary_part
                || wo.aennr.as_deref() == Some(cm.aennr.as_str())
                || wo.reservations.iter().any(|r| r.matnr == primary_part)
                || parent_assemblies_of_part.contains(&wo.matnr);
            if !wo_impacted {
                continue;
            }
            let qty_past_op: Decimal = wo
                .confirmations
                .iter()
                .map(|c| c.confirmed_yield_qty)
                .max()
                .unwrap_or(Decimal::ZERO);
            let affected_op = wo
                .confirmations
                .first()
                .and_then(|c| c.vornr.trim().parse::<u32>().ok())
                .or_else(|| {
                    wo.operations
                        .first()
                        .and_then(|op| op.vornr.trim().parse::<u32>().ok())
                })
                .or(Some(20));
            let gstrp = wo.start_date.unwrap_or(run.as_of_date);
            let gltrp = wo.finish_date.unwrap_or(gstrp);
            open_wos.push(SapOpenWorkOrder {
                aufnr: wo.aufnr.clone(),
                part_id: PartId::from(wo.matnr.as_str()),
                plant: PlantId::from(wo.werks.as_str()),
                revlv: wo.revlv.clone(),
                planned_qty: wo.qty,
                gstrp,
                gltrp,
                qty_past_affected_op: qty_past_op,
                affected_op_seq: affected_op,
                wip_unit_cost_override: None,
            });
            for (idx, r) in wo.reservations.iter().enumerate() {
                resb.push(SapOrderReservation {
                    rsnum: format!("RES-{}", wo.aufnr),
                    rspos: format!("{:04}", idx + 1),
                    aufnr: wo.aufnr.clone(),
                    component_part_id: PartId::from(r.matnr.as_str()),
                    plant: PlantId::from(wo.werks.as_str()),
                    required_qty: r.required_qty,
                    withdrawn_qty: r.withdrawn_qty,
                    required_date: gstrp,
                    component_rev: None,
                });
            }
        }

        let report = analyze_aenr_cutover_blast_radius(&aenr, &aeoi, &geom_delta, &open_wos, &resb)?;
        blast_radius_reports.push(report);
    }

    // DMS DRAW/DRAD/DRAT supplier-releasable packets.
    let dms_links: Vec<DmsDocumentLink> = plm
        .dms_documents
        .iter()
        .map(|d| DmsDocumentLink {
            dokar: d.dokar.clone(),
            doknr: d.doknr.clone(),
            dokvr: d.dokvr.clone(),
            doktl: if d.doktl.trim().is_empty() {
                "000".to_string()
            } else {
                d.doktl.clone()
            },
            dokst: d.dokst.clone(),
            description: d.description.clone(),
            linked_object_type: d.linked_object_type.clone(),
            linked_object_key: d.linked_object_key.clone(),
            file_path_or_url: None,
        })
        .collect();
    let supplier_releasable_docs: Vec<DmsDocumentLink> =
        filter_supplier_releasable_docs(&dms_links)
            .into_iter()
            .cloned()
            .collect();
    let linked_keys: BTreeSet<String> = dms_links
        .iter()
        .map(|d| d.linked_object_key.clone())
        .collect();
    let supplier_packets: Vec<_> = linked_keys
        .iter()
        .map(|k| build_supplier_document_packet(&dms_links, k))
        .collect();

    // Classification profiles (KLAH/KSSK/CABN/CAWN/AUSP + MARA ZZ_* extensions).
    let classifications: Vec<Value> = plm
        .classifications
        .iter()
        .map(|c| {
            let profile = ClassificationProfile {
                object_key: c.object_key.clone(),
                class_type: c.class_type.clone(),
                class_name: c.class_name.clone(),
                attributes: c
                    .attributes
                    .iter()
                    .map(|(k, v)| ClassificationAttribute::new(k, k, v, None))
                    .collect(),
                zz_extensions: mara_zz.get(&c.object_key).cloned().unwrap_or_default(),
            };
            let mut val = serde_json::to_value(&profile).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("allowed_values".into(), json!(c.allowed_values));
            }
            val
        })
        .collect();

    // Cross-plant MARC.REVLV drift detection.
    let plant_revs: Vec<PlantRevisionSnapshot> = plm
        .material_plant_statuses
        .iter()
        .map(|s| PlantRevisionSnapshot {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            revlv: s.revlv.clone(),
            mmsta: if s.mmsta.trim().is_empty() {
                None
            } else {
                Some(s.mmsta.clone())
            },
            mmstd: s.mmstd,
        })
        .collect();
    let revlv_drift_findings = detect_cross_plant_revlv_drift(&plant_revs);

    let quality_notifications = ops_opt
        .map(|o| o.quality_notifications)
        .unwrap_or_default();

    let primary_report = blast_radius_reports.first();
    Ok(json!({
        "aennr": primary_report.map(|r| r.aennr.as_str()).unwrap_or(""),
        "datuv": primary_report.map(|r| r.datuv),
        "primary_blast_radius": primary_report,
        "blast_radius_reports": blast_radius_reports,
        "dms_documents": dms_links,
        "dms_documents_detail": plm.dms_documents,
        "supplier_releasable_docs": supplier_releasable_docs,
        "supplier_packets": supplier_packets,
        "classifications": classifications,
        "quality_notifications": quality_notifications,
        "production_orders": plm.production_orders,
        "material_plant_statuses": plm.material_plant_statuses,
        "plant_status_rules": convert_t141_rules(&plm),
        "revlv_drift_findings": revlv_drift_findings,
    }))
}

/// Validates a material and plant against `MARA.MSTAE`, `MARC.MMSTA`, and `T141` plant status
/// rules for the requested order action.
pub fn validate_engineering_order(
    db: &TenantDb,
    req: ValidatePlantOrderRequest,
) -> HanaServiceResult<Value> {
    let material = strip_alpha_zeros(req.material.trim());
    let plant = req.plant.trim().to_string();
    if material.is_empty() || plant.is_empty() {
        return Err(HanaServiceError::Validation(
            "material and plant are required".to_string(),
        ));
    }

    let run = load_latest_run(db)?;
    let as_of = parse_optional_date(req.as_of.as_deref(), run.as_of_date)?;
    let plm: HanaEngineeringPlmProjection = load_projection(db, domain_keys::ENGINEERING_PLM)?;
    let t141_rules = convert_t141_rules(&plm);

    let action = match req
        .order_type
        .as_deref()
        .unwrap_or("PO")
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "WO" | "WORK_ORDER" | "PRODUCTION_ORDER" => PlantOrderAction::WorkOrder,
        "SO" | "SALES_ORDER" => PlantOrderAction::SalesOrder,
        "MRP" | "MRP_PLANNING" => PlantOrderAction::MrpPlanning,
        _ => PlantOrderAction::PurchaseOrder,
    };

    let status_row = plm
        .material_plant_statuses
        .iter()
        .find(|s| strip_alpha_zeros(&s.matnr) == material && s.werks == plant);

    let (mstae, mmsta, mmstd, status_desc) = match status_row {
        Some(row) => (
            Some(row.mstae.as_str()),
            Some(row.mmsta.as_str()),
            row.mmstd,
            row.status_description.clone(),
        ),
        None => (None, None, None, String::new()),
    };

    let order_type_out = req.order_type.unwrap_or_else(|| "PO".to_string());
    match validate_plant_material_status_for_action(
        mstae,
        mmsta,
        &t141_rules,
        action,
        mmstd,
        Some(as_of),
    ) {
        Ok(res) => Ok(json!({
            "allowed": res.allowed,
            "material": material,
            "plant": plant,
            "order_type": order_type_out,
            "qty": req.qty,
            "as_of": as_of,
            "active_mstae": res.active_mstae,
            "active_mmsta": res.active_mmsta,
            "warnings": res.warnings,
        })),
        Err(err) => Err(HanaServiceError::PlantMaterialBlocked {
            message: err.to_string(),
            details: json!({
                "allowed": false,
                "material": material,
                "plant": plant,
                "order_type": order_type_out,
                "mstae": mstae.unwrap_or(""),
                "mmsta": mmsta.unwrap_or(""),
                "mmstd": mmstd,
                "status_description": status_desc,
            }),
        }),
    }
}

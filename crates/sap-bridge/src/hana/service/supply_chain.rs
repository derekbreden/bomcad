//! SAP HANA supply-chain views: MMBE special stock and batch expiry, MRP date-effective BOM
//! explosion and quota allocation, and MM procurement execution (`EKBE`, `EORD`, subcontracting).

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{BusinessCalendar, Currency, Money, PartId, PlantId, VendorId};
use bomcad_ledger::StockLedger;
use bomcad_mrp::{
    DemandSource, DependentReservation, IndependentDemand, LotSizingPolicy, MakeOrBuyV2, MrpPartV2,
    MrpType, MrpV2Input, PlannedOrder, PlannedOrderKind, PlanningSegment, ScheduledReceipt,
    SupplySource,
    sap_extensions::{
        BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
        SapMrpExplosionInput, SourceListEntry, allocate_by_quota_and_source_list_on,
        explode_date_effective_bom_for_parent, filter_valid_batches, run_sap_mrp_explosion,
    },
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::sap_extensions::{
    EkbeHistoryRowV2, PoExecutionState, QmInspectionHold, SourceListRule, SubcontractMovement,
    UsageDecisionCode, check_source_list_vendor, reconcile_ekbe_history_v2,
    reconcile_qm_holds_against_insme, reconcile_subcon_541_543, select_eord_source,
};
use chrono::Datelike;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hana::service::{
    HanaServiceResult, load_latest_run, load_projection, parse_optional_date,
};
use crate::hana::{
    HanaBasisOrgProjection, HanaEngineeringPlmProjection, HanaInventoryMmbeProjection,
    HanaMrpBomProjection, HanaProcureMmProjection, HanaQuotaEntry, HanaSalesSdProjection,
    HanaSandboxStore, domain_keys,
};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct SpecialStockQuery {
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct MrpPlanQuery {
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

fn bucket_display_label(bucket_kind: &str, special_stock_ind: &str) -> String {
    match (bucket_kind, special_stock_ind) {
        ("unrestricted", "BATCH")
        | ("batch_unrestricted", _)
        | ("expired_batch", _)
        | ("batch_expired", _) => "Batch Stock (MCHB / MCHA.VFDAT)".into(),
        ("unrestricted", _) => "Unrestricted (MARD.LABST)".into(),
        ("quarantine", _) | ("quality_inspection", _) | (_, "Q-INSP") => {
            "Quality Inspection (MARD.INSME / MCHB.CINSM)".into()
        }
        ("blocked", _) => "Blocked Stock (MARD.SPEME / MCHB.CSPEM)".into(),
        ("customer_returns", _) => "Customer Returns (MARD.RETME)".into(),
        ("in_transit", _) => "In-Transit Stock (MARD.UMLME / MARC.TRAME)".into(),
        ("subcontractor_o_stock", _) | (_, "O") => "Subcontractor Stock O (MSLB)".into(),
        ("sales_order_e_stock", _) | (_, "E") => "Sales Order Stock E (MSKA)".into(),
        ("vendor_consignment_k_stock", _) | (_, "K") => {
            "Vendor Consignment K (MKOL @ $0.00 GL)".into()
        }
        _ => format!("{bucket_kind} ({special_stock_ind})"),
    }
}

/// Groups SAP `MCHB` batch rows by `(matnr, plant, sloc, batch)` so separate `CLABS`, `CINSM`,
/// and `CSPEM` stock buckets populate `unrestricted_qty`, `quality_qty`, and `blocked_qty` while
/// applying `QALS`/`QAVE` rejected-lot blocks. Expired `CLABS` rows remain in `unrestricted_qty`
/// so `filter_valid_batches(as_of)` reports exact `excluded_expired_qty`.
fn build_batch_expiry_records(
    inv: &HanaInventoryMmbeProjection,
    plant_filter: Option<&str>,
    material_filter: Option<&str>,
) -> Vec<BatchExpiryRecord> {
    let rejected_batches: BTreeSet<(String, String, String)> = inv
        .inspection_lots
        .iter()
        .filter(|lot| {
            matches!(
                UsageDecisionCode::from_sap_vcode(lot.usage_decision.as_deref()),
                UsageDecisionCode::Rejected
            )
        })
        .filter_map(|lot| {
            let charg = lot.charg.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
            Some((lot.matnr.clone(), lot.werks.clone(), charg.to_string()))
        })
        .collect();

    let mut grouped: BTreeMap<(String, String, String, String), BatchExpiryRecord> = BTreeMap::new();
    for r in &inv.stock_rows {
        if !(r.sap_table.eq_ignore_ascii_case("MCHB") || r.batch.is_some()) {
            continue;
        }
        if let Some(p) = plant_filter
            && r.plant != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && r.matnr != m
        {
            continue;
        }
        let batch_id = r.batch.clone().unwrap_or_default();
        let key = (
            r.matnr.clone(),
            r.plant.clone(),
            r.sloc.clone(),
            batch_id.clone(),
        );
        let rec = grouped.entry(key).or_insert_with(|| BatchExpiryRecord {
            part_id: PartId::from(r.matnr.as_str()),
            plant: PlantId::from(r.plant.as_str()),
            storage_location: r.sloc.clone(),
            batch_id: batch_id.clone(),
            unrestricted_qty: Decimal::ZERO,
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: r.vfdat,
            heat_lot: r.zz_heat_lot.clone(),
            mill_cert_url: r.zz_mill_cert_url.clone(),
        });
        if rec.vfdat.is_none() {
            rec.vfdat = r.vfdat;
        }
        if rec.heat_lot.is_none() {
            rec.heat_lot = r.zz_heat_lot.clone();
        }
        if rec.mill_cert_url.is_none() {
            rec.mill_cert_url = r.zz_mill_cert_url.clone();
        }
        let is_qave_rejected =
            rejected_batches.contains(&(r.matnr.clone(), r.plant.clone(), batch_id));
        match r.bucket_kind.as_str() {
            "quarantine" | "quality_inspection" => rec.quality_qty += r.qty,
            "blocked" | "customer_returns" => rec.blocked_qty += r.qty,
            _ if is_qave_rejected => rec.blocked_qty += r.qty,
            _ => rec.unrestricted_qty += r.qty,
        }
    }
    grouped.into_values().collect()
}

/// Returns MMBE stock buckets, batch shelf-life filtering, QM hold reconciliation, in-transit
/// stock, and live `StockLedger` projections across HANA companies.
pub fn get_mrp_special_stock(
    db: &TenantDb,
    query: &SpecialStockQuery,
) -> HanaServiceResult<Value> {
    let run = load_latest_run(db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let inv: HanaInventoryMmbeProjection = load_projection(db, domain_keys::INVENTORY_MMBE)?;
    let basis: HanaBasisOrgProjection = load_projection(db, domain_keys::BASIS_ORG)?;
    let mrp_opt: Option<HanaMrpBomProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::MRP_BOM)
            .ok()
            .flatten();

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let material_filter = query
        .material
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let batch_records = build_batch_expiry_records(&inv, plant_filter, material_filter);
    let batch_filter = filter_valid_batches(&batch_records, as_of);

    // Project live stock ledger layers per HANA company from the tenant event store.
    let mut stock_ledger_summaries = BTreeMap::new();
    for co in basis.topology.companies.keys() {
        if let Ok(ledger) = StockLedger::project(db, co) {
            let buckets: Vec<Value> = ledger
                .non_zero_positions()
                .map(|pos| {
                    json!({
                        "plant": pos.key.plant.0,
                        "sloc": pos.key.storage_location.0,
                        "part_id": pos.key.part_id.0,
                        "bucket": pos.key.bucket,
                        "lot_id": pos.key.lot_id.as_ref().map(|x| x.0.as_str()),
                        "qty": pos.on_hand.to_string(),
                        "total_value": pos.total_value().to_string(),
                        "currency": pos.currency,
                    })
                })
                .collect();
            stock_ledger_summaries.insert(
                co.as_str().to_string(),
                json!({
                    "company": co.as_str(),
                    "layer_count": buckets.len(),
                    "layers": buckets,
                }),
            );
        }
    }

    // Reconcile QALS/QAVE inspection lots against MARD.INSME / MCHB.CINSM.
    let mut qm_reconciliations = Vec::new();
    for lot in &inv.inspection_lots {
        if let Some(p) = plant_filter
            && lot.werks != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && lot.matnr != m
        {
            continue;
        }
        let insme_qty: Decimal = inv
            .stock_rows
            .iter()
            .filter(|r| {
                matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                    && r.plant == lot.werks
                    && r.matnr == lot.matnr
                    && lot
                        .charg
                        .as_deref()
                        .filter(|c| !c.trim().is_empty())
                        .is_none_or(|c| r.batch.is_none() || r.batch.as_deref() == Some(c))
            })
            .map(|r| r.qty)
            .sum();
        let hold = QmInspectionHold {
            inspection_lot_id: lot.prueflos.clone(),
            part_id: PartId::from(lot.matnr.as_str()),
            plant: PlantId::from(lot.werks.as_str()),
            storage_location: inv
                .stock_rows
                .iter()
                .find(|r| {
                    matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                        && r.plant == lot.werks
                        && r.matnr == lot.matnr
                })
                .map(|r| r.sloc.clone())
                .unwrap_or_default(),
            batch_id: lot.charg.clone(),
            po_number: lot.ebeln.clone(),
            vendor_id: lot.lifnr.as_deref().map(VendorId::from),
            lot_qty: lot.lot_qty,
            insme_stock_qty: insme_qty,
            usage_decision: UsageDecisionCode::from_sap_vcode(lot.usage_decision.as_deref()),
            decision_date: None,
            created_on: as_of,
        };
        let recon = reconcile_qm_holds_against_insme(std::slice::from_ref(&hold), insme_qty);
        qm_reconciliations.push(json!({
            "hold": hold,
            "reconciliation": recon,
            "jest_statuses": lot.jest_statuses,
        }));
    }

    let mut buckets = Vec::new();
    for (idx, row) in inv.stock_rows.iter().enumerate() {
        if let Some(p) = plant_filter
            && row.plant != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && row.matnr != m
        {
            continue;
        }
        let is_expired =
            row.vfdat.is_some_and(|v| v < as_of) || (row.vfdat.is_none() && row.expired);
        let nettable = if row.sap_table.eq_ignore_ascii_case("MCHB") {
            matches!(
                row.bucket_kind.as_str(),
                "unrestricted" | "batch_unrestricted" | "expired_batch" | "batch_expired"
            ) && !is_expired
        } else {
            row.nettable_for_mrp && !is_expired
        };
        let note = if row.special_stock_ind == "K" {
            "Vendor-owned consignment stock: $0.00 balance-sheet GL valuation".to_string()
        } else if is_expired {
            format!(
                "EXPIRED batch (VFDAT {}) excluded from MRP/ATP netting as of {as_of}",
                row.vfdat.map(|d| d.to_string()).unwrap_or_default()
            )
        } else if let Some(ref qals) = row.qals_lot_id {
            format!("Held by QM inspection lot QALS {qals} (blocked from general ATP)")
        } else if row.special_stock_ind == "O" {
            format!(
                "Subcontractor vendor stock O at {} (GL {})",
                row.partner_or_order_ref.as_deref().unwrap_or(""),
                row.gl_account
            )
        } else if row.special_stock_ind == "E" {
            format!(
                "MTO Sales Order stock E pegged exclusively to {}",
                row.partner_or_order_ref.as_deref().unwrap_or("")
            )
        } else if row.bucket_kind == "customer_returns" {
            "Customer Return 651 receipt (MARD.RETME) — excluded from general ATP".to_string()
        } else if row.bucket_kind == "in_transit" {
            "Stock-in-transfer / STO transit (MARD.UMLME / MARC.TRAME)".to_string()
        } else {
            format!("{} {}", row.sap_table, row.sap_key)
        };

        buckets.push(json!({
            "id": format!("MMBE-{idx:03}"),
            "company_code": row.company_code,
            "sap_table": row.sap_table,
            "sap_key": row.sap_key,
            "special_stock_indicator": row.special_stock_ind,
            "bucket_kind": row.bucket_kind,
            "bucket_label": bucket_display_label(&row.bucket_kind, &row.special_stock_ind),
            "plant": row.plant,
            "sloc": row.sloc,
            "material": row.matnr,
            "matnr": row.matnr,
            "batch": row.batch,
            "batch_or_owner": row.batch.as_deref().or(row.partner_or_order_ref.as_deref()).unwrap_or(""),
            "partner_or_order_ref": row.partner_or_order_ref,
            "qty": row.qty.to_string(),
            "unit": row.uom,
            "uom": row.uom,
            "nettable_for_mrp": nettable,
            "gl_account": row.gl_account,
            "valuation": format!("{} {}", row.gl_value, row.currency),
            "gl_value": row.gl_value.to_string(),
            "currency": row.currency,
            "vfdat": row.vfdat,
            "expired": is_expired,
            "qals_lot": row.qals_lot_id,
            "zz_heat_lot": row.zz_heat_lot,
            "zz_mill_cert_url": row.zz_mill_cert_url,
            "note": note,
        }));
    }

    let in_transit_stock: Vec<_> = mrp_opt
        .as_ref()
        .map(|m| {
            m.in_transit_stock
                .iter()
                .filter(|t| plant_filter.is_none_or(|p| t.plant == p))
                .filter(|t| material_filter.is_none_or(|mat| t.matnr == mat))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    Ok(json!({
        "as_of_date": as_of,
        "bucket_count": buckets.len(),
        "buckets": buckets,
        "batch_filter": batch_filter,
        "inspection_lots": inv.inspection_lots,
        "qm_reconciliations": qm_reconciliations,
        "in_transit_stock": in_transit_stock,
        "stock_ledger_summaries": stock_ledger_summaries,
    }))
}

/// Runs SAP date-effective BOM explosion, phantom blow-through, alternative item groups,
/// batch shelf-life filtering, multi-plant MRP netting, and `EQUK`/`EQUP`/`EORD` sourcing.
pub fn get_mrp_plan(db: &TenantDb, query: &MrpPlanQuery) -> HanaServiceResult<Value> {
    let run = load_latest_run(db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mrp_proj: HanaMrpBomProjection = load_projection(db, domain_keys::MRP_BOM)?;
    let sales_proj: HanaSalesSdProjection = load_projection(db, domain_keys::SALES_SD)?;
    let inv_proj: HanaInventoryMmbeProjection = load_projection(db, domain_keys::INVENTORY_MMBE)?;
    let proc_proj: HanaProcureMmProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::PROCURE_MM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let plm_proj: HanaEngineeringPlmProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::ENGINEERING_PLM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let basis_opt: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let bom_edges: Vec<DateEffectiveBomEdge> = mrp_proj
        .bom_edges
        .iter()
        .map(|e| DateEffectiveBomEdge {
            plant: PlantId::from(e.werks.as_str()),
            parent: PartId::from(e.parent_matnr.as_str()),
            child: PartId::from(e.child_matnr.as_str()),
            item_no: Some(e.posnr.clone()),
            fixed_qty: false,
            qty_per: e.qty_per,
            scrap_rate: Decimal::ZERO,
            valid_from: e.valid_from,
            valid_to: e.valid_to,
            is_phantom: e.is_phantom,
            alt_item_group: e.alt_item_group.clone(),
            alt_priority: e.alt_priority,
            alt_strategy: e.alt_strategy.clone(),
            usage_prob_pct: e.usage_prob_pct,
            eco_number: e.eco_number.clone(),
        })
        .collect();

    let mut quota_groups: BTreeMap<(String, String, String), Vec<&HanaQuotaEntry>> =
        BTreeMap::new();
    for q in &mrp_proj.quota_arrangements {
        if let Some(ref pf) = plant_filter
            && &q.werks != pf
        {
            continue;
        }
        quota_groups
            .entry((q.qunum.clone(), q.matnr.clone(), q.werks.clone()))
            .or_default()
            .push(q);
    }
    let quotas: Vec<QuotaArrangement> = quota_groups
        .into_iter()
        .map(|((qunum, matnr, werks), entries)| {
            let valid_from = entries.first().and_then(|e| e.valid_from);
            let valid_to = entries.first().and_then(|e| e.valid_to);
            let items = entries
                .into_iter()
                .map(|e| QuotaArrangementItem {
                    item_no: e.qupos.trim().parse::<u32>().unwrap_or(1),
                    vendor_id: e.vendor_id.clone(),
                    quota_pct: e.quota_pct,
                    quota_allocated_qty: Decimal::ZERO,
                    quota_base_qty: Decimal::ZERO,
                })
                .collect();
            QuotaArrangement {
                quota_number: qunum,
                part_id: PartId::from(matnr.as_str()),
                plant: PlantId::from(werks.as_str()),
                valid_from,
                valid_to,
                items,
            }
        })
        .collect();

    let source_list: Vec<SourceListEntry> = mrp_proj
        .source_lists
        .iter()
        .filter(|s| plant_filter.as_deref().is_none_or(|pf| s.werks == pf))
        .map(|s| SourceListEntry {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: s.vendor_id.clone(),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            mrp_relevant: Some("1".to_string()),
            block_reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    let batch_records = build_batch_expiry_records(&inv_proj, plant_filter.as_deref(), None);

    let phantom_parts: BTreeSet<(PartId, PlantId)> = mrp_proj
        .plant_materials
        .iter()
        .filter(|m| m.is_phantom || m.sobsl.trim() == "50")
        .map(|m| {
            (
                PartId::from(m.matnr.as_str()),
                PlantId::from(m.werks.as_str()),
            )
        })
        .collect();
    let bom_parents: BTreeSet<(PartId, PlantId)> = bom_edges
        .iter()
        .map(|e| (e.parent.clone(), e.plant.clone()))
        .collect();

    let mut independent_demands: Vec<IndependentDemand> = Vec::new();
    let mut date_effective_explosions: Vec<Value> = Vec::new();
    let mut combined_gross: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut combined_alpgr: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut blown_phantoms: BTreeSet<String> = BTreeSet::new();
    let mut flat_explosions: Vec<Value> = Vec::new();

    for order in &sales_proj.orders {
        if order.is_return || order.is_credit_memo || order.is_contract {
            continue;
        }
        for line in &order.lines {
            if line.is_rejected || line.open_qty <= Decimal::ZERO {
                continue;
            }
            if let Some(ref pf) = plant_filter
                && &line.werks != pf
            {
                continue;
            }
            let due_date = line
                .schedule_lines
                .iter()
                .filter_map(|s| s.delivery_date)
                .max()
                .or(order.requested_delivery_date)
                .unwrap_or(as_of);

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            independent_demands.push(IndependentDemand {
                id: format!("{}/{}", order.vbeln, line.posnr),
                part_id: part_id.clone(),
                plant: plant_id.clone(),
                source: DemandSource::SalesOrder,
                due_date,
                qty: line.open_qty,
            });

            if bom_parents.contains(&(part_id.clone(), plant_id.clone())) {
                let expl = explode_date_effective_bom_for_parent(
                    &bom_edges,
                    &phantom_parts,
                    &part_id,
                    &plant_id,
                    due_date,
                    line.open_qty,
                    true,
                )?;

                for ph in &expl.blown_through_phantoms {
                    blown_phantoms.insert(ph.0.clone());
                }
                for req in &expl.requirements {
                    *combined_gross
                        .entry(req.child.0.clone())
                        .or_insert(Decimal::ZERO) += req.required_qty;
                    let rule_tag = if let Some(ref g) = req.alt_item_group {
                        format!("ALPGR {g}")
                    } else if !req.via_phantoms.is_empty() {
                        format!("Phantom Blow-Through ({})", req.via_phantoms[0])
                    } else if let Some(ref eco) = req.eco_number {
                        format!("Date-Effective ECO {eco}")
                    } else {
                        "STPO BOM".to_string()
                    };
                    flat_explosions.push(json!({
                        "order_id": order.vbeln,
                        "demand_date": due_date,
                        "plant": req.plant.0,
                        "parent_material": part_id.0,
                        "component": req.child.0,
                        "rule_tag": rule_tag,
                        "req_qty": req.required_qty.to_string(),
                        "unit": "EA",
                        "planned_order": format!("PLD-{}-{}", order.vbeln, req.child.0),
                        "vendor": Value::Null,
                        "sap_table": "STPO",
                        "sap_key": format!("{}/{}", req.parent.0, req.child.0),
                        "eco_number": req.eco_number,
                        "via_phantoms": req.via_phantoms,
                        "note": format!("Exploded on {due_date} for {} EA {}", line.open_qty, part_id.0),
                    }));
                }
                for grp in &expl.alt_item_allocations {
                    for m in &grp.allocations {
                        *combined_alpgr
                            .entry((grp.alt_item_group.clone(), m.child.0.clone()))
                            .or_insert(Decimal::ZERO) += m.allocated_qty;
                    }
                }

                date_effective_explosions.push(json!({
                    "order_id": order.vbeln,
                    "parent_material": line.matnr,
                    "plant": line.werks,
                    "demand_date": due_date,
                    "parent_qty": line.open_qty.to_string(),
                    "explosion": expl,
                }));
            }
        }
    }

    // Active PBIM/PBED planned independent requirements (forecast PIRs).
    let mut active_pirs = Vec::new();
    for (idx, pir) in mrp_proj.pir_forecasts.iter().enumerate() {
        if !pir.active || pir.open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &pir.werks != pf
        {
            continue;
        }
        active_pirs.push(pir.clone());
        independent_demands.push(IndependentDemand {
            id: format!("PIR-{}-{:03}", pir.bdzei, idx + 1),
            part_id: PartId::from(pir.matnr.as_str()),
            plant: PlantId::from(pir.werks.as_str()),
            source: DemandSource::Forecast,
            due_date: pir.period_date.unwrap_or(as_of),
            qty: pir.open_qty,
        });
    }

    // Build MRP part definitions from MBEW standard costs and MARC planning parameters.
    let mut unit_cost_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut make_or_buy_by_part_plant: BTreeMap<(PartId, PlantId), MakeOrBuyV2> = BTreeMap::new();
    let mut mrp_parts: Vec<MrpPartV2> = mrp_proj
        .plant_materials
        .iter()
        .map(|m| {
            let part_id = PartId::from(m.matnr.as_str());
            let plant_id = PlantId::from(m.werks.as_str());
            let make_or_buy = if m.beskz.trim().eq_ignore_ascii_case("E")
                || bom_parents.contains(&(part_id.clone(), plant_id.clone()))
            {
                MakeOrBuyV2::Make
            } else {
                MakeOrBuyV2::Buy
            };
            let lead_days = if matches!(make_or_buy, MakeOrBuyV2::Make) && m.dzeit_inhouse_days > 0
            {
                m.dzeit_inhouse_days
            } else {
                m.plifz
            };
            unit_cost_by_part_plant
                .insert((part_id.clone(), plant_id.clone()), m.standard_unit_cost);
            make_or_buy_by_part_plant
                .insert((part_id.clone(), plant_id.clone()), make_or_buy.clone());

            let safe_unit_cost = m.standard_unit_cost.max(Decimal::ZERO);
            let safe_safety_stock = m.eisbe.max(Decimal::ZERO);
            let mut p = MrpPartV2::new(
                part_id,
                plant_id,
                make_or_buy,
                lead_days,
                safe_unit_cost,
            );
            p.safety_stock = safe_safety_stock;
            p.gr_processing_days = i64::from(m.webaz_gr_days);
            p.is_phantom = m.is_phantom || m.sobsl.trim() == "50";
            p.mrp_type = if m.deleted_lvorm {
                MrpType::NdNoPlanning
            } else {
                match m.dismm.trim().to_ascii_uppercase().as_str() {
                    "ND" => MrpType::NdNoPlanning,
                    "VB" | "VM" if m.minbe_reorder_point > Decimal::ZERO => {
                        MrpType::VbReorderPoint {
                            reorder_point: m.minbe_reorder_point,
                        }
                    }
                    _ => MrpType::Pd,
                }
            };
            p.lot_sizing_policy = match m.disls.trim().to_ascii_uppercase().as_str() {
                "HB" if m.mabst_max_stock > Decimal::ZERO
                    && m.mabst_max_stock >= safe_safety_stock =>
                {
                    Some(LotSizingPolicy::ReplenishToMax {
                        max_stock_level: m.mabst_max_stock,
                    })
                }
                "WB" => Some(LotSizingPolicy::WeeklyBucket),
                "MB" => Some(LotSizingPolicy::MonthlyBucket),
                "FX" if m.bstmi > Decimal::ZERO => Some(LotSizingPolicy::FixedOrderQty(m.bstmi)),
                _ => None,
            };
            if m.bstmi > Decimal::ZERO {
                p.min_lot_size = Some(m.bstmi);
            }
            if m.bstma > Decimal::ZERO && m.bstma >= m.bstmi {
                p.max_lot_size = Some(m.bstma);
            }
            if m.bstrf > Decimal::ZERO {
                p.rounding_value = Some(m.bstrf);
            }
            p
        })
        .collect();

    // Open scheduled receipts across POs, WOs, PRs, firmed planned orders, and reservations.
    let mut scheduled_receipts: Vec<ScheduledReceipt> = Vec::new();
    let mut open_purchase_orders: Vec<Value> = Vec::new();
    for po in &proc_proj.purchase_orders {
        let supply_src = if po.is_sto {
            SupplySource::StockTransferOrder
        } else {
            SupplySource::PurchaseOrder
        };
        for line in &po.lines {
            if line.loekz_deleted
                || line.elikz_delivery_completed
                || line.open_gr_qty <= Decimal::ZERO
            {
                continue;
            }
            if let Some(ref pf) = plant_filter
                && &line.werks != pf
            {
                continue;
            }
            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            let open_sched_lines: Vec<_> = line
                .schedule_lines
                .iter()
                .filter(|sl| sl.open_qty > Decimal::ZERO)
                .collect();
            if !open_sched_lines.is_empty() {
                for sl in open_sched_lines {
                    let due = sl
                        .delivery_date
                        .or(po.earliest_delivery_date)
                        .or(po.doc_date)
                        .unwrap_or(as_of);
                    scheduled_receipts.push(ScheduledReceipt {
                        id: format!("PO-{}/{}/{}", po.ebeln, line.ebelp, sl.etenr),
                        part_id: part_id.clone(),
                        plant: plant_id.clone(),
                        source: supply_src,
                        due_date: due,
                        qty: sl.open_qty,
                    });
                }
            } else {
                let due = po.earliest_delivery_date.or(po.doc_date).unwrap_or(as_of);
                scheduled_receipts.push(ScheduledReceipt {
                    id: format!("PO-{}/{}", po.ebeln, line.ebelp),
                    part_id,
                    plant: plant_id,
                    source: supply_src,
                    due_date: due,
                    qty: line.open_gr_qty,
                });
            }
            open_purchase_orders.push(json!({
                "ebeln": po.ebeln,
                "ebelp": line.ebelp,
                "bsart": po.bsart,
                "is_sto": po.is_sto,
                "vendor_id": po.vendor_id,
                "matnr": line.matnr,
                "werks": line.werks,
                "ordered_qty": line.ordered_qty.to_string(),
                "received_qty": line.received_qty_net.to_string(),
                "open_gr_qty": line.open_gr_qty.to_string(),
                "due_date": line
                    .schedule_lines
                    .iter()
                    .filter(|sl| sl.open_qty > Decimal::ZERO)
                    .filter_map(|sl| sl.delivery_date)
                    .min()
                    .or(po.earliest_delivery_date)
                    .or(po.doc_date),
            }));
        }
    }

    let mut open_work_orders: Vec<Value> = Vec::new();
    let mut wo_reservations: Vec<DependentReservation> = Vec::new();
    for wo in &plm_proj.production_orders {
        if wo.is_closed_or_deleted {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &wo.werks != pf
        {
            continue;
        }
        let open_wo_qty = (wo.qty - wo.delivered_qty_wemng).max(Decimal::ZERO);
        let due_date = wo.finish_date.or(wo.start_date).unwrap_or(as_of);
        if open_wo_qty > Decimal::ZERO {
            scheduled_receipts.push(ScheduledReceipt {
                id: format!("WO-{}", wo.aufnr),
                part_id: PartId::from(wo.matnr.as_str()),
                plant: PlantId::from(wo.werks.as_str()),
                source: SupplySource::WorkOrder,
                due_date,
                qty: open_wo_qty,
            });
            open_work_orders.push(json!({
                "aufnr": wo.aufnr,
                "matnr": wo.matnr,
                "werks": wo.werks,
                "qty": wo.qty.to_string(),
                "delivered_qty_wemng": wo.delivered_qty_wemng.to_string(),
                "open_qty": open_wo_qty.to_string(),
                "start_date": wo.start_date,
                "finish_date": wo.finish_date,
                "status_codes": wo.status_codes,
                "operations_count": wo.operations.len(),
            }));
        }
        let req_date = wo.start_date.unwrap_or(as_of);
        for (idx, res) in wo.reservations.iter().enumerate() {
            let open_res_qty = (res.required_qty - res.withdrawn_qty).max(Decimal::ZERO);
            if open_res_qty > Decimal::ZERO {
                wo_reservations.push(DependentReservation {
                    source: bomcad_mrp::ReservationSource::WorkOrder {
                        reservation_id: format!("RES-{}-{:04}", wo.aufnr, idx + 1),
                        work_order_id: wo.aufnr.clone(),
                    },
                    part_id: PartId::from(res.matnr.as_str()),
                    plant: PlantId::from(wo.werks.as_str()),
                    segment: PlanningSegment::PlantUnrestricted,
                    required_date: req_date,
                    open_qty: open_res_qty,
                });
            }
        }
    }

    let mut open_purchase_requisitions = Vec::new();
    for pr in &mrp_proj.purchase_requisitions {
        if pr.is_closed_or_deleted || pr.open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &pr.werks != pf
        {
            continue;
        }
        open_purchase_requisitions.push(pr.clone());
        scheduled_receipts.push(ScheduledReceipt {
            id: format!("PR-{}/{}", pr.banfn, pr.bnfpo),
            part_id: PartId::from(pr.matnr.as_str()),
            plant: PlantId::from(pr.werks.as_str()),
            source: SupplySource::PurchaseRequisition,
            due_date: pr.delivery_date.unwrap_or(as_of),
            qty: pr.open_qty,
        });
    }

    let mut open_planned_orders = Vec::new();
    let mut firmed_planned_orders: Vec<PlannedOrder> = Vec::new();
    for plaf in &mrp_proj.planned_orders {
        if plaf.qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &plaf.werks != pf
        {
            continue;
        }
        open_planned_orders.push(plaf.clone());
        if plaf.is_firmed {
            let part_id = PartId::from(plaf.matnr.as_str());
            let plant_id = PlantId::from(plaf.werks.as_str());
            let kind = match plaf.order_type_paart.trim().to_ascii_uppercase().as_str() {
                "NB" | "PR" => PlannedOrderKind::Buy,
                "LA" | "PE" | "KD" => PlannedOrderKind::Make,
                _ => match make_or_buy_by_part_plant.get(&(part_id.clone(), plant_id.clone())) {
                    Some(MakeOrBuyV2::Make) => PlannedOrderKind::Make,
                    Some(MakeOrBuyV2::Transfer { source_plant, .. }) => {
                        PlannedOrderKind::Transfer {
                            source_plant: source_plant.clone(),
                        }
                    }
                    _ => PlannedOrderKind::Buy,
                },
            };
            let uc = unit_cost_by_part_plant
                .get(&(part_id.clone(), plant_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let start_date = plaf.start_date.or(plaf.finish_date).unwrap_or(as_of);
            let due_date = plaf.finish_date.or(plaf.start_date).unwrap_or(start_date);
            firmed_planned_orders.push(PlannedOrder {
                id: format!("PLAF-{}", plaf.plnum),
                part_id,
                plant: plant_id,
                kind,
                llc: 0,
                start_date,
                due_date,
                qty: plaf.qty,
                estimated_cost: (plaf.qty * uc).normalize(),
            });
        }
    }

    let mut seen_part_plant: BTreeSet<(PartId, PlantId)> = mrp_parts
        .iter()
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();
    for (pid, pl) in independent_demands
        .iter()
        .map(|d| (d.part_id.clone(), d.plant.clone()))
        .chain(
            scheduled_receipts
                .iter()
                .map(|r| (r.part_id.clone(), r.plant.clone())),
        )
        .chain(
            firmed_planned_orders
                .iter()
                .map(|o| (o.part_id.clone(), o.plant.clone())),
        )
        .chain(
            wo_reservations
                .iter()
                .map(|r| (r.part_id.clone(), r.plant.clone())),
        )
    {
        if seen_part_plant.insert((pid.clone(), pl.clone())) {
            let mob = if bom_parents.contains(&(pid.clone(), pl.clone())) {
                MakeOrBuyV2::Make
            } else {
                MakeOrBuyV2::Buy
            };
            mrp_parts.push(MrpPartV2::new(pid, pl, mob, 5, Decimal::ZERO));
        }
    }

    let mut plant_initial_stock: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut subcontractor_stock: BTreeMap<(PartId, PlantId, String), Decimal> = BTreeMap::new();
    for row in &inv_proj.stock_rows {
        if let Some(ref pf) = plant_filter
            && &row.plant != pf
        {
            continue;
        }
        if row.sap_table.eq_ignore_ascii_case("MARD") && row.nettable_for_mrp && !row.expired {
            *plant_initial_stock
                .entry((
                    PartId::from(row.matnr.as_str()),
                    PlantId::from(row.plant.as_str()),
                ))
                .or_insert(Decimal::ZERO) += row.qty;
        } else if row.special_stock_ind == "O"
            && row.qty > Decimal::ZERO
            && let Some(ref vendor) = row.partner_or_order_ref
            && !vendor.trim().is_empty()
        {
            *subcontractor_stock
                .entry((
                    PartId::from(row.matnr.as_str()),
                    PlantId::from(row.plant.as_str()),
                    vendor.clone(),
                ))
                .or_insert(Decimal::ZERO) += row.qty;
        }
    }

    let mut in_transit_stock_map: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut filtered_in_transit = Vec::new();
    for t in &mrp_proj.in_transit_stock {
        if let Some(ref pf) = plant_filter
            && &t.plant != pf
        {
            continue;
        }
        if t.qty > Decimal::ZERO {
            filtered_in_transit.push(t.clone());
            *in_transit_stock_map
                .entry((
                    PartId::from(t.matnr.as_str()),
                    PlantId::from(t.plant.as_str()),
                ))
                .or_insert(Decimal::ZERO) += t.qty;
        }
    }

    let mut base_input = MrpV2Input::new(as_of, BusinessCalendar::standard_mon_fri("HANA-MRP"));
    base_input.parts = mrp_parts;
    base_input.plant_initial_stock = plant_initial_stock;
    base_input.scheduled_receipts = scheduled_receipts;
    base_input.independent_demands = independent_demands;
    base_input.firmed_planned_orders = firmed_planned_orders;
    base_input.wo_reservations = wo_reservations.clone();
    base_input.subcontractor_stock = subcontractor_stock;
    base_input.in_transit_stock = in_transit_stock_map;
    if let Some(ref basis) = basis_opt {
        for plant_info in basis.topology.plants.values() {
            if !plant_info.factory_calendar.trim().is_empty()
                || !plant_info.country_iso2.trim().is_empty()
            {
                base_input.plant_calendars.insert(
                    plant_info.plant_id.clone(),
                    BusinessCalendar::from_code(
                        &plant_info.factory_calendar,
                        &plant_info.country_iso2,
                        as_of.year(),
                    ),
                );
            }
        }
    }

    let sap_mrp_input = SapMrpExplosionInput {
        base_input,
        date_effective_bom: bom_edges.clone(),
        batch_records,
        quota_arrangements: quotas.clone(),
        source_list: source_list.clone(),
    };
    let mrp_output = run_sap_mrp_explosion(&sap_mrp_input)?;

    // Quota arrangement (EQUK/EQUP) and EORD source-list allocations.
    let mut quota_allocations = Vec::new();
    for q in &quotas {
        let req_qty = combined_gross
            .get(&q.part_id.0)
            .copied()
            .filter(|v| *v > Decimal::ZERO)
            .or_else(|| {
                let plo_qty: Decimal = mrp_output
                    .mrp_output
                    .planned_orders
                    .iter()
                    .filter(|o| o.part_id == q.part_id && o.plant == q.plant)
                    .map(|o| o.qty)
                    .sum();
                (plo_qty > Decimal::ZERO).then_some(plo_qty)
            })
            .or_else(|| {
                let pr_qty: Decimal = open_purchase_requisitions
                    .iter()
                    .filter(|pr| pr.matnr == q.part_id.0 && pr.werks == q.plant.0)
                    .map(|pr| pr.open_qty)
                    .sum();
                (pr_qty > Decimal::ZERO).then_some(pr_qty)
            })
            .unwrap_or(Decimal::ZERO);
        if req_qty <= Decimal::ZERO {
            continue;
        }
        let parent_material = bom_edges
            .iter()
            .find(|e| e.child == q.part_id && e.plant == q.plant)
            .map(|e| e.parent.0.clone())
            .unwrap_or_else(|| q.part_id.0.clone());
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|e| e.part_id == q.part_id && e.plant == q.plant)
            .cloned()
            .collect();
        let alloc = allocate_by_quota_and_source_list_on(
            req_qty,
            std::slice::from_ref(q),
            &part_eord,
            Some(as_of),
        )?;
        for a in &alloc.allocations {
            flat_explosions.push(json!({
                "order_id": "QUOTA-ALLOC",
                "demand_date": as_of,
                "plant": q.plant.0,
                "parent_material": parent_material,
                "component": q.part_id.0,
                "rule_tag": format!("EQUK/EQUP {}%", a.effective_share_pct),
                "req_qty": a.allocated_qty.to_string(),
                "unit": "EA",
                "planned_order": format!("PR-{}-{}", q.part_id.0, a.vendor_id),
                "vendor": a.vendor_id,
                "sap_table": "EQUP",
                "sap_key": format!("{}/{}", q.quota_number, a.vendor_id),
                "note": format!("Quota split ({:?}) for {} EA total", a.reason, req_qty),
            }));
        }
        quota_allocations.push(json!({
            "part_id": q.part_id.0,
            "plant": q.plant.0,
            "quota_number": q.quota_number,
            "requested_qty": req_qty.to_string(),
            "allocation": alloc,
        }));
    }

    let mut source_list_evaluations = Vec::new();
    let eord_keys: BTreeSet<(PartId, PlantId)> = source_list
        .iter()
        .map(|s| (s.part_id.clone(), s.plant.clone()))
        .collect();
    for (part_id, plant) in eord_keys {
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|s| s.part_id == part_id && s.plant == plant)
            .cloned()
            .collect();
        let part_quotas: Vec<QuotaArrangement> = quotas
            .iter()
            .filter(|q| q.part_id == part_id && q.plant == plant)
            .cloned()
            .collect();
        let sample_qty = combined_gross
            .get(&part_id.0)
            .copied()
            .filter(|v| *v > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let eval = allocate_by_quota_and_source_list_on(
            sample_qty,
            &part_quotas,
            &part_eord,
            Some(as_of),
        )?;
        source_list_evaluations.push(json!({
            "part_id": part_id.0,
            "plant": plant.0,
            "evaluation": eval,
        }));
    }

    let phantom_planned_order_count = mrp_output
        .mrp_output
        .planned_orders
        .iter()
        .filter(|o| blown_phantoms.contains(&o.part_id.0))
        .count();

    let combined_gross_str: BTreeMap<String, String> = combined_gross
        .into_iter()
        .map(|(k, v)| (k, v.normalize().to_string()))
        .collect();
    let combined_alpgr_vec: Vec<Value> = combined_alpgr
        .into_iter()
        .map(|((grp, part), qty)| {
            json!({
                "alt_item_group": grp,
                "part_id": part,
                "allocated_qty": qty.normalize().to_string(),
            })
        })
        .collect();

    Ok(json!({
        "as_of_date": as_of,
        "plant_filter": plant_filter,
        "date_effective_explosions": date_effective_explosions,
        "combined_gross_requirements": combined_gross_str,
        "combined_alt_item_allocations": combined_alpgr_vec,
        "blown_through_phantoms": blown_phantoms,
        "phantom_planned_order_count": phantom_planned_order_count,
        "quota_allocations": quota_allocations,
        "source_list_evaluations": source_list_evaluations,
        "open_purchase_orders": open_purchase_orders,
        "open_work_orders": open_work_orders,
        "open_purchase_requisitions": open_purchase_requisitions,
        "open_planned_orders": open_planned_orders,
        "pir_forecasts": active_pirs,
        "wo_reservations": wo_reservations,
        "in_transit_stock": filtered_in_transit,
        "purchasing_info_records": mrp_proj.purchasing_info_records,
        "mrp_explosion": mrp_output,
        "explosions": flat_explosions,
    }))
}

/// Returns hydrated MM purchase orders with `EKBE` execution states, `EORD` vendor source-list
/// checks, subcontracting `541`/`543` reconciliations, purchase requisitions, and info records.
pub fn get_procure_orders(db: &TenantDb) -> HanaServiceResult<Value> {
    let run = load_latest_run(db)?;
    let as_of = run.as_of_date;
    let proc_proj: HanaProcureMmProjection = load_projection(db, domain_keys::PROCURE_MM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection(db, domain_keys::MRP_BOM)?;
    let inv_proj: HanaInventoryMmbeProjection = load_projection(db, domain_keys::INVENTORY_MMBE)?;
    let basis_opt: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let eord_rules: Vec<SourceListRule> = mrp_proj
        .source_lists
        .iter()
        .map(|s| SourceListRule {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: VendorId::from(s.vendor_id.as_str()),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    let mut subcon_reconciliations = Vec::new();
    for sc in &proc_proj.subcontract_reconciliations {
        let comp_row = inv_proj.stock_rows.iter().find(|r| {
            r.special_stock_ind == "O"
                && r.plant == sc.plant
                && r.matnr == sc.component_matnr
        });
        let (unit_cost, ccy) = comp_row
            .map(|r| {
                let uc = if r.qty > Decimal::ZERO {
                    (r.gl_value / r.qty).round_dp(r.currency.minor_units())
                } else {
                    Decimal::ZERO
                };
                (uc, r.currency)
            })
            .or_else(|| {
                mrp_proj
                    .plant_materials
                    .iter()
                    .find(|m| m.matnr == sc.component_matnr && m.werks == sc.plant)
                    .map(|m| (m.standard_unit_cost, m.valuation_currency))
            })
            .unwrap_or_else(|| {
                let co_ccy = basis_opt
                    .as_ref()
                    .and_then(|b| {
                        b.topology
                            .company_for_plant(&sc.plant)
                            .map(|co| b.topology.currency_for_company(&co))
                    })
                    .unwrap_or(Currency::USD);
                (Decimal::ZERO, co_ccy)
            });

        let movements = vec![
            SubcontractMovement {
                doc_number: format!("{}-541", sc.po_number),
                posting_date: as_of,
                bwart: "541".to_string(),
                qty: sc.issued_541_qty,
            },
            SubcontractMovement {
                doc_number: format!("{}-543", sc.po_number),
                posting_date: as_of,
                bwart: "543".to_string(),
                qty: sc.consumed_543_qty,
            },
        ];
        let expected_po_gl = Money::new(sc.remaining_po_mslb_qty * unit_cost, ccy).rounded();
        let actual_po_gl = Money::new(
            (sc.remaining_po_mslb_qty * unit_cost) - sc.gl_1315_delta,
            ccy,
        )
        .rounded();
        let recon = reconcile_subcon_541_543(
            &sc.po_number,
            VendorId::from(sc.vendor_id.as_str()),
            PlantId::from(sc.plant.as_str()),
            PartId::from(sc.finished_matnr.as_str()),
            PartId::from(sc.component_matnr.as_str()),
            sc.finished_101_qty,
            Decimal::ONE,
            &movements,
            sc.remaining_po_mslb_qty,
            Money::new(unit_cost, ccy),
            actual_po_gl,
        )?;

        subcon_reconciliations.push(json!({
            "po_number": sc.po_number,
            "company_code": sc.company_code,
            "plant": sc.plant,
            "vendor_id": sc.vendor_id,
            "finished_matnr": sc.finished_matnr,
            "component_matnr": sc.component_matnr,
            "issued_541_qty": recon.issued_541_qty.to_string(),
            "consumed_543_qty": recon.consumed_543_qty.to_string(),
            "finished_101_qty": recon.finished_received_qty.to_string(),
            "scrap_variance_qty": recon.scrap_variance_qty.to_string(),
            "remaining_po_mslb_qty": recon.remaining_mslb_qty.to_string(),
            "total_vendor_mslb_qty": sc.total_vendor_mslb_qty.to_string(),
            "expected_gl_1315_value": expected_po_gl,
            "gl_1315_delta": recon.gl_1315_variance.amount.to_string(),
            "is_reconciled": recon.is_reconciled,
            "reconciliation": recon,
        }));
    }

    let default_doc_year = as_of.year() as u16;
    let mut orders = Vec::new();
    for po in &proc_proj.purchase_orders {
        let mut line_states = Vec::new();
        let mut primary_exec: Option<PoExecutionState> = None;
        let mut eord_blocked = po.vendor_eord_blocked;
        let mut fixed_alt_vendor: Option<String> = None;
        let mut eord_outcomes = Vec::new();

        for line in &po.lines {
            let ekbe_rows: Vec<EkbeHistoryRowV2> = line
                .ekbe_history
                .iter()
                .enumerate()
                .map(|(i, ev)| EkbeHistoryRowV2 {
                    po_number: po.ebeln.clone(),
                    po_line: line.ebelp.clone(),
                    doc_number: ev.belnr.clone(),
                    doc_year: ev
                        .posting_date
                        .map(|d| d.year() as u16)
                        .unwrap_or(default_doc_year),
                    doc_item: format!("{:04}", i + 1),
                    vgabe: ev.vgabe.clone(),
                    bwart: if ev.bwart.trim().is_empty() {
                        None
                    } else {
                        Some(ev.bwart.clone())
                    },
                    shkzg: ev.shkzg.clone(),
                    posting_date: ev.posting_date.unwrap_or(as_of),
                    qty: ev.qty,
                    // Amounts are already TCURX-scaled by the ingestor.
                    doc_amount: Some(ev.amount_scaled),
                    doc_currency: Some(ev.currency),
                    doc_tcurx_currdec: None,
                    local_amount: ev.local_amount_scaled,
                    local_currency: ev.local_currency,
                    local_tcurx_currdec: None,
                })
                .collect();

            let exec = reconcile_ekbe_history_v2(
                &po.ebeln,
                &line.ebelp,
                line.ordered_qty,
                Money::new(line.unit_price_normalized, po.currency),
                &ekbe_rows,
            )?;

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            let vendor_id = VendorId::from(po.vendor_id.as_str());
            let eord_check =
                check_source_list_vendor(&eord_rules, &part_id, &plant_id, &vendor_id, as_of);
            if eord_check.is_blocked() {
                eord_blocked = true;
            }
            let alt = select_eord_source(&eord_rules, &part_id, &plant_id, as_of)
                .ok()
                .flatten()
                .map(|v| v.0);
            if fixed_alt_vendor.is_none() && alt.as_deref() != Some(po.vendor_id.as_str()) {
                fixed_alt_vendor = alt.clone();
            }
            eord_outcomes.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "outcome": eord_check,
                "fixed_alternative_vendor": alt,
            }));

            if primary_exec.is_none() {
                primary_exec = Some(exec.clone());
            }
            line_states.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "pstyp": line.pstyp,
                "knttp": line.knttp,
                "is_subcontract": line.is_subcontract,
                "elikz_delivery_completed": line.elikz_delivery_completed,
                "erekz_final_invoice": line.erekz_final_invoice,
                "loekz_deleted": line.loekz_deleted,
                "ordered_qty": line.ordered_qty.to_string(),
                "uom": line.uom,
                "peinh": line.peinh.to_string(),
                "netpr_scaled": line.netpr_scaled.to_string(),
                "unit_price_normalized": line.unit_price_normalized.to_string(),
                "line_total": line.line_total.to_string(),
                "schedule_lines": line.schedule_lines,
                "execution_state": exec,
            }));
        }

        let first_line = po.lines.first();
        let total_ordered_value: Decimal = po.lines.iter().map(|l| l.line_total).sum();
        let subcon_match = subcon_reconciliations
            .iter()
            .find(|s| s.get("po_number").and_then(Value::as_str) == Some(po.ebeln.as_str()))
            .cloned();

        orders.push(json!({
            "ebeln": po.ebeln,
            "bsart": po.bsart,
            "is_sto": po.is_sto,
            "earliest_delivery_date": po.earliest_delivery_date,
            "company": po.company_code,
            "company_code": po.company_code,
            "plant": first_line.map(|l| l.werks.as_str()).unwrap_or(""),
            "currency": po.currency,
            "doc_date": po.doc_date,
            "vendor_id": po.vendor_id,
            "vendor_name": po.vendor_name,
            "material": first_line.map(|l| l.matnr.as_str()).unwrap_or(""),
            "pstyp": first_line.map(|l| l.pstyp.as_str()).unwrap_or("0"),
            "ordered_qty": first_line.map(|l| l.ordered_qty.to_string()).unwrap_or_else(|| "0".into()),
            "unit_price": first_line.map(|l| l.unit_price_normalized.to_string()).unwrap_or_else(|| "0".into()),
            "po_total": total_ordered_value.to_string(),
            "net_received_qty": primary_exec.as_ref().map(|e| e.net_received_qty.to_string()).unwrap_or_else(|| "0".into()),
            "open_gr_qty": primary_exec.as_ref().map(|e| e.open_gr_qty.to_string()).unwrap_or_else(|| "0".into()),
            "invoiced_qty": primary_exec.as_ref().map(|e| e.invoiced_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_qty": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_value": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_value.amount.to_string()).unwrap_or_else(|| "0".into()),
            "is_over_billed": primary_exec.as_ref().is_some_and(|e| e.is_over_billed),
            "eord_blocked": eord_blocked,
            "eord_note": if eord_blocked {
                format!(
                    "Vendor {} blocked by EORD.NOTKZ='X'; fixed alternative: {}",
                    po.vendor_id,
                    fixed_alt_vendor.as_deref().unwrap_or("none")
                )
            } else {
                "Vendor active in EORD".to_string()
            },
            "fixed_alternative_vendor": fixed_alt_vendor,
            "eord_checks": eord_outcomes,
            "ekbe_timeline": primary_exec.as_ref().map(|e| &e.timeline),
            "execution_state": primary_exec,
            "subcontract_summary": subcon_match,
            "scaling_note": po.scaling_note,
            "lines": line_states,
        }));
    }

    Ok(json!({
        "as_of_date": as_of,
        "count": orders.len(),
        "orders": orders,
        "subcontract_reconciliations": subcon_reconciliations,
        "eord_source_list_rules": eord_rules,
        "purchase_requisitions": mrp_proj.purchase_requisitions,
        "purchasing_info_records": mrp_proj.purchasing_info_records,
    }))
}

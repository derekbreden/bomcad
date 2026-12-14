//! SAP `LTMC` Live Cutover Loader into [`bomcad_master::MasterStore`] over [`bomcad_platform_db::TenantDb`].
//!
//! Runs the `bomcad-sap-bridge` shadow-diff anomaly pre-check first, reports blocking errors vs
//! warnings, and atomically imports clean SAP S/4HANA (`MARA`/`MARC`/`STKO`/`STPO`/`CRHD`/`PLKO`/
//! `PLPO`/`LFA1`/`EINA`) & SAP Business One (`OITM`/`OITT`/`ITT1`/`OCRD`) rows directly into
//! `MasterStore` (`ItemRecord` with full MRP 1–4 parameters & PIR breaks, `BomRecord`,
//! `RoutingRecord`, `WorkCenterRecord`, `VendorRecord`).

use std::collections::BTreeMap;
use std::path::Path;

use bomcad_erp_core::ErpResult;
use bomcad_master::{
    BomLineRecord, BomRecord, Form1099Type, ItemKind, ItemRecord, MasterStore, MrpLotSizing,
    MrpType, PirBreak, PlanningStrategy, PlantMrpSettings, PostalAddress, RoutingOpRecord,
    RoutingRecord, SpecialProcurement, VendorRecord, WorkCenterRecord,
};
use bomcad_platform_db::TenantDb;
use bomcad_sap_bridge::{
    LtmcBomRecord, LtmcCutoverOptions, LtmcCutoverReport, LtmcItemKind, LtmcItemRecord,
    LtmcLotSizing, LtmcMrpType, LtmcPlanningStrategy, LtmcPlantMrpSettings, LtmcPostalAddress,
    LtmcRoutingRecord, LtmcSpecialProcurement, LtmcVendorRecord, LtmcWorkCenterRecord,
    stage_sap_ltmc_cutover,
};

/// Executes a live SAP `LTMC` cutover from S/4HANA (`s4_dir`) and/or B1 (`b1_dir`) extract
/// directories directly into `MasterStore` inside a single atomic `TenantDb` writer transaction.
///
/// Uses default [`LtmcCutoverOptions`] (blocking errors abort cleanly with 0 rows written;
/// warnings are reported without blocking).
pub fn cutover_sap_to_master(
    s4_dir: Option<&Path>,
    b1_dir: Option<&Path>,
    company: &str,
    plant: &str,
    db: &TenantDb,
) -> ErpResult<LtmcCutoverReport> {
    cutover_sap_to_master_with_options(
        s4_dir,
        b1_dir,
        company,
        plant,
        db,
        &LtmcCutoverOptions::default(),
    )
}

/// Executes a live SAP `LTMC` cutover into `MasterStore` with explicit [`LtmcCutoverOptions`]
/// (supporting `dry_run`, `skip_blocked_entities`, `allow_warnings`, `functional_currency`, etc.).
pub fn cutover_sap_to_master_with_options(
    s4_dir: Option<&Path>,
    b1_dir: Option<&Path>,
    company: &str,
    plant: &str,
    db: &TenantDb,
    options: &LtmcCutoverOptions,
) -> ErpResult<LtmcCutoverReport> {
    let (bundle, mut report) = stage_sap_ltmc_cutover(s4_dir, b1_dir, company, plant, options)?;

    if report.blocked || options.dry_run {
        return Ok(report);
    }

    let (imported, updated) = db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;

        let mut imp = bomcad_sap_bridge::LtmcEntityCounts::default();
        let mut upd = bomcad_sap_bridge::LtmcEntityCounts::default();

        macro_rules! upsert_rec {
            ($ty:ty, $id:expr, $rec:expr, $imp_field:ident, $upd_field:ident) => {{
                if let Some(existing) = MasterStore::get::<$ty>(tx, $id)? {
                    if existing.status == "archived" {
                        let new_ver =
                            MasterStore::restore(tx, <$ty as bomcad_master::MasterEntity>::KIND, $id, existing.version)?;
                        MasterStore::update(tx, &$rec, new_ver)?;
                    } else {
                        MasterStore::update(tx, &$rec, existing.version)?;
                    }
                    upd.$upd_field += 1;
                } else {
                    MasterStore::create(tx, &$rec)?;
                    imp.$imp_field += 1;
                }
            }};
        }

        for v in &bundle.vendors {
            let rec = to_master_vendor(v);
            upsert_rec!(VendorRecord, rec.id.as_str(), rec, vendors, vendors);
        }
        for wc in &bundle.work_centers {
            let rec = to_master_work_center(wc);
            upsert_rec!(WorkCenterRecord, &rec.id, rec, work_centers, work_centers);
        }
        for item in &bundle.items {
            let rec = to_master_item(item);
            upsert_rec!(ItemRecord, rec.id.as_str(), rec, items, items);
        }
        for bom in &bundle.boms {
            let rec = to_master_bom(bom);
            upsert_rec!(BomRecord, &rec.id, rec, boms, boms);
        }
        for routing in &bundle.routings {
            let rec = to_master_routing(routing);
            upsert_rec!(RoutingRecord, &rec.id, rec, routings, routings);
        }

        Ok((imp, upd))
    })?;

    report.imported_counts = imported;
    report.updated_counts = updated;
    report.cutover_executed = true;
    Ok(report)
}

fn to_master_address(a: &LtmcPostalAddress) -> PostalAddress {
    PostalAddress {
        street: a.street.clone(),
        street2: None,
        city: a.city.clone(),
        state: a.state.clone(),
        postal_code: a.postal_code.clone(),
        country_iso2: a.country_iso2.clone(),
    }
}

fn to_master_vendor(v: &LtmcVendorRecord) -> VendorRecord {
    VendorRecord {
        id: v.id.clone(),
        company: v.company.clone(),
        code: v.code.clone(),
        name: v.name.clone(),
        email: v.email.clone(),
        phone: v.phone.clone(),
        address: v.address.as_ref().map(to_master_address),
        currency: v.currency,
        payment_terms_days: v.payment_terms_days,
        tax_id_tin: v.tax_id_tin.clone(),
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: None,
        is_subcontractor: v.is_subcontractor,
        intercompany_partner: v.intercompany_partner.clone(),
    }
}

fn to_master_work_center(wc: &LtmcWorkCenterRecord) -> WorkCenterRecord {
    WorkCenterRecord {
        id: wc.id.clone(),
        company: wc.company.clone(),
        plant_id: wc.plant_id.clone(),
        code: wc.code.clone(),
        name: wc.name.clone(),
        daily_capacity_minutes: wc.daily_capacity_minutes,
        shifts_per_day: wc.shifts_per_day,
        machine_count: 1,
        labor_rate_per_hr: wc.labor_rate_per_hr,
        machine_overhead_rate_per_hr: wc.machine_overhead_rate_per_hr,
        setup_rate_per_hr: None,
        alternate_wc_id: wc.alternate_wc_id.clone(),
        equipment_ids: Vec::new(),
    }
}

fn to_master_plant_mrp(m: &LtmcPlantMrpSettings) -> PlantMrpSettings {
    PlantMrpSettings {
        mrp_type: match m.mrp_type {
            LtmcMrpType::PD => MrpType::PD,
            LtmcMrpType::VB => MrpType::VB,
            LtmcMrpType::ND => MrpType::ND,
        },
        mrp_controller: m.mrp_controller.clone(),
        planning_strategy: match m.planning_strategy {
            LtmcPlanningStrategy::MakeToStock10 => PlanningStrategy::MakeToStock10,
            LtmcPlanningStrategy::MakeToOrder20 => PlanningStrategy::MakeToOrder20,
            LtmcPlanningStrategy::PlanningWithFinalAssembly40 => {
                PlanningStrategy::PlanningWithFinalAssembly40
            }
        },
        lot_sizing: match m.lot_sizing {
            LtmcLotSizing::EX => MrpLotSizing::EX,
            LtmcLotSizing::FX => MrpLotSizing::FX,
            LtmcLotSizing::HB => MrpLotSizing::HB,
            LtmcLotSizing::MB => MrpLotSizing::MB,
            LtmcLotSizing::WB => MrpLotSizing::WB,
            LtmcLotSizing::PK => MrpLotSizing::PK,
        },
        fixed_lot_size: m.fixed_lot_size,
        min_lot_size: m.min_lot_size,
        max_lot_size: m.max_lot_size,
        max_stock_level: None,
        reorder_point: None,
        rounding_value: m.rounding_value,
        planning_calendar: None,
        safety_stock: m.safety_stock,
        safety_time_days: m.safety_time_days,
        gr_processing_days: m.gr_processing_days,
        planning_time_fence_days: m.planning_time_fence_days,
        lead_time_days: m.lead_time_days,
        assembly_scrap_pct: m.assembly_scrap_pct,
        special_procurement: match m.special_procurement {
            LtmcSpecialProcurement::None => SpecialProcurement::None,
            LtmcSpecialProcurement::Subcontract30 => SpecialProcurement::Subcontract30,
            LtmcSpecialProcurement::StoTransfer40 => SpecialProcurement::StoTransfer40,
            LtmcSpecialProcurement::Phantom50 => SpecialProcurement::Phantom50,
        },
        source_plant: m.source_plant.clone(),
        discontinuation_date: m.discontinuation_date,
        followup_item_id: m.followup_item_id.clone(),
        approved_substitutes: Vec::new(),
        preferred_vendor_id: m.preferred_vendor_id.clone(),
        pir_price_breaks: m
            .pir_price_breaks
            .iter()
            .map(|p| PirBreak {
                min_qty: p.min_qty,
                unit_price_6dp: p.unit_price_6dp,
                currency: p.currency,
                lead_time_days: p.lead_time_days,
            })
            .collect(),
        purchasing_group: None,
        procurement_type: None,
        material_status: None,
        ..PlantMrpSettings::default()
    }
}

fn to_master_item(i: &LtmcItemRecord) -> ItemRecord {
    let plant_mrp: BTreeMap<String, PlantMrpSettings> = i
        .plant_mrp
        .iter()
        .map(|(k, v)| (k.clone(), to_master_plant_mrp(v)))
        .collect();
    ItemRecord {
        id: i.id.clone(),
        company: i.company.clone(),
        sku: i.sku.clone(),
        name: i.name.clone(),
        description: i.description.clone(),
        kind: match i.kind {
            LtmcItemKind::Manufactured => ItemKind::Manufactured,
            LtmcItemKind::Purchased => ItemKind::Purchased,
            LtmcItemKind::RawBarStock => ItemKind::RawBarStock,
            LtmcItemKind::Service => ItemKind::Service,
            LtmcItemKind::NonInventory => ItemKind::NonInventory,
            LtmcItemKind::Phantom => ItemKind::Phantom,
        },
        base_unit: i.base_unit,
        uom_conversions: Vec::new(),
        standard_unit_cost_6dp: i.standard_unit_cost_6dp,
        default_sell_price: i.default_sell_price,
        revenue_account: None,
        cogs_account: None,
        inventory_account: None,
        service_tax_category: None,
        cad_part_id: None,
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: None,
        plant_mrp,
        revision: None,
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    }
}

fn to_master_bom(b: &LtmcBomRecord) -> BomRecord {
    BomRecord {
        id: b.id.clone(),
        company: b.company.clone(),
        plant_id: b.plant_id.clone(),
        parent_item_id: b.parent_item_id.clone(),
        revision: b.revision.clone(),
        alt_bom: b.alt_bom.clone(),
        valid_from: b.valid_from,
        valid_to: b.valid_to,
        base_qty: b.base_qty,
        lines: b
            .lines
            .iter()
            .map(|l| BomLineRecord {
                component_item_id: l.component_item_id.clone(),
                qty_per: l.qty_per,
                unit: l.unit,
                component_scrap_pct: l.component_scrap_pct,
                is_phantom: l.is_phantom,
                operation_seq: l.operation_seq,
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            })
            .collect(),
    }
}

fn to_master_routing(r: &LtmcRoutingRecord) -> RoutingRecord {
    RoutingRecord {
        id: r.id.clone(),
        company: r.company.clone(),
        plant_id: r.plant_id.clone(),
        item_id: r.item_id.clone(),
        revision: r.revision.clone(),
        ops: r
            .ops
            .iter()
            .map(|o| RoutingOpRecord {
                op_seq: o.op_seq,
                name: o.name.clone(),
                work_center_id: o.work_center_id.clone(),
                setup_minutes: o.setup_minutes,
                run_minutes_per_unit: o.run_minutes_per_unit,
                is_outside_process: o.is_outside_process,
                subcontract_vendor_id: o.subcontract_vendor_id.clone(),
                outside_min_lot_charge: o.outside_min_lot_charge,
                outside_per_unit_charge: o.outside_per_unit_charge,
                inspection_plan_id: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use bomcad_erp_core::VendorId;
    use rust_decimal::Decimal;
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::live_odata::{TenantDbODataProvider, live_odata_router};

    #[tokio::test]
    async fn cutover_sap_to_master_persists_full_mrp_records_and_exposes_live_odata() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let s4_dir = tmp.path().join("s4");
        let b1_dir = tmp.path().join("b1");
        fs::create_dir_all(&s4_dir).unwrap();
        fs::create_dir_all(&b1_dir).unwrap();

        fs::write(
            s4_dir.join("MARA.csv"),
            "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\n\
             VT-MCR-800,FERT,EA,VoltTrack 800mm Heavy Reel,92.0,KG\n\
             VT-MOTOR-132,ROH,EA,IEC132 Helical Geared Drive Motor,24.0,KG\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("MARC.csv"),
            "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,BSTFE,BSTMI,BSTMA,BSTRF,PLIFZ,EISBE,SHZET,WEBAZ,FXHOR,AUSSS,BESKZ,SOBSL\n\
             VT-MCR-800,US-01,PD,M01,20,EX,,1,20,1,15,2,2,1,10,1.0,E,\n\
             VT-MOTOR-132,US-01,PD,B01,10,FX,10,5,50,5,21,8,4,2,14,0.5,F,\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("STKO.csv"),
            "STLNR,MATNR,WERKS,STLAN,STLAL,BMENG,BMEIN,DATUV,DATUB\n\
             BOM-800,VT-MCR-800,US-01,1,01,1,EA,2026-01-01,2030-12-31\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("STPO.csv"),
            "STLNR,MATNR,IDNRK,MENGE,MEINS,DUMPS,DATUV,DATUB,POSNR,WERKS\n\
             BOM-800,VT-MCR-800,VT-MOTOR-132,1,EA,,2026-01-01,2030-12-31,0010,US-01\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("CRHD.csv"),
            "ARBPL,WERKS,KTEXT,DAILY_CAP_MIN,SHIFTS,LABOR_RATE,MACHINE_RATE\n\
             WC-ASM-01,US-01,Drive Assembly Bay,480,1,82.00,32.00\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("PLKO.csv"),
            "PLNNR,PLNAL,MATNR,WERKS,KTEXT\n\
             RTG-800,01,VT-MCR-800,US-01,800mm Reel Assembly\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("PLPO.csv"),
            "PLNNR,VORNR,ARBPL,VGW01,VGW02,VGE01,VGE02,LTXA1\n\
             RTG-800,0010,WC-ASM-01,45,120,MIN,MIN,Mount IEC132 Motor & Drum\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("LFA1.csv"),
            "LIFNR,NAME1,LAND1,ORT01,REGIO,PSTLZ,STRAS,WAERS,ZTERM\n\
             VEND-SEW,SEW-Eurodrive USA,US,Lyman,SC,29365,1295 Old Spartanburg Hwy,USD,NT30\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("EINA.csv"),
            "INFNR,MATNR,LIFNR,WERKS,NETPR,PEINH,WAERS,MINBM,APLFZ\n\
             5300010,VT-MOTOR-132,VEND-SEW,US-01,1240.00,1,USD,5,21\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("OITM.csv"),
            "ItemCode,ItemName,InvntryUom,AvgPrice,OnHand,U_CorpMatnr\n\
             MX-SUB-KIT,Regional Mounting Kit,EA,75.00,12,\n\
             MX-MOTOR-132,Motor IEC132,EA,1240.00,5,VT-MOTOR-132\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("OITT.csv"),
            "Code,TreeType,Quantity,ToWH\n\
             MX-SUB-KIT,P,1,WH-MX\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("ITT1.csv"),
            "Father,Code,Quantity,Warehouse,IssueMthd\n\
             MX-SUB-KIT,MX-MOTOR-132,1,WH-MX,B\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("OCRD.csv"),
            "CardCode,CardName,CardType,LicTradNum,Currency\n\
             VEND-MX-FAST,Tornillos del Norte SA,S,TDN990101AAA,MXN\n",
        )
        .unwrap();

        let db = Arc::new(TenantDb::open_in_memory().expect("tenant db"));
        let report = cutover_sap_to_master(
            Some(&s4_dir),
            Some(&b1_dir),
            "US01",
            "US-01",
            db.as_ref(),
        )
        .expect("cutover");

        assert!(
            report.cutover_executed,
            "expected cutover_executed=true, blocking_errors={:?}, warnings={:?}",
            report.blocking_errors, report.warnings
        );
        assert!(!report.blocked);
        assert_eq!(report.imported_counts.vendors, 2);
        assert_eq!(report.imported_counts.work_centers, 1);
        assert_eq!(report.imported_counts.items, 3);
        assert_eq!(report.imported_counts.boms, 2); // S/4 BOM-800 + B1 B1-BOM-MX-SUB-KIT
        assert_eq!(report.imported_counts.routings, 1);

        // Verify persisted directly inside MasterStore with full MRP 1-4 params & EINA PIR breaks
        db.with_reader(|conn| {
            let motor = MasterStore::get::<ItemRecord>(conn, "VT-MOTOR-132")?
                .expect("VT-MOTOR-132 in MasterStore");
            let mrp = motor.data.plant_mrp.get("US-01").expect("US-01 MRP");
            assert_eq!(mrp.mrp_controller, "B01");
            assert_eq!(mrp.lot_sizing, MrpLotSizing::FX);
            assert_eq!(mrp.fixed_lot_size, Some(Decimal::from(10)));
            assert_eq!(mrp.safety_time_days, 4);
            assert_eq!(mrp.gr_processing_days, 2);
            assert_eq!(mrp.planning_time_fence_days, 14);
            assert_eq!(mrp.preferred_vendor_id, Some(VendorId::new("VEND-SEW")));
            assert_eq!(mrp.pir_price_breaks.len(), 1);
            assert_eq!(mrp.pir_price_breaks[0].unit_price_6dp, Decimal::from(1240));

            let bom = MasterStore::get::<BomRecord>(conn, "BOM-800")?.expect("BOM-800");
            assert_eq!(bom.data.lines.len(), 1);
            let rtg = MasterStore::get::<RoutingRecord>(conn, "RTG-800")?.expect("RTG-800");
            assert_eq!(rtg.data.ops[0].work_center_id, "WC-ASM-01");
            let wc = MasterStore::get::<WorkCenterRecord>(conn, "WC-ASM-01")?.expect("WC-ASM-01");
            assert_eq!(wc.data.daily_capacity_minutes, 480);
            let vend = MasterStore::get::<VendorRecord>(conn, "VEND-SEW")?.expect("VEND-SEW");
            assert_eq!(vend.data.payment_terms_days, 30);
            Ok(())
        })
        .expect("verify MasterStore");

        // Verify cutover records are IMMEDIATELY visible via live CQRS OData v4 router!
        let provider = Arc::new(
            TenantDbODataProvider::new(Arc::clone(&db))
                .expect("provider")
                .with_company("US01"),
        );
        let router = live_odata_router(provider);
        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product('VT-MCR-800')?$expand=to_Plant")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["Product"], "VT-MCR-800");
        assert_eq!(body["to_Plant"][0]["PlannedDeliveryDurationInDays"], 15);
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use bomcad_erp_core::{
    CompanyCode, Currency, ErpOrigin, EventFilter, EventStore, PartId, PlantId,
};
use bomcad_ledger::StockEventPayload;
use bomcad_maintenance::{
    Equipment, MaintenanceOrder, MeterReading, PmDueEvaluation, PmPlan,
};
use bomcad_mes::{
    CompletedUnitHandoff, GenealogyLink, MesStation, OperationExecution, StationId,
    StationQueueItem, StepClearanceOverlay,
};
use bomcad_ops::WorkOrderId;
use bomcad_sap_bridge::{B1Extract, S4Extract, SapLandscapeSnapshot};
use bomcad_wire::{
    MaterialBomEntity, MaterialBomItemEntity, MaterialDocumentHeaderEntity,
    MaterialDocumentItemEntity, ODataDataset, ProductEntity, ProductPlantEntity, SalesOrderEntity,
};
use bomcad_wms::{
    BinLocation, BinOccupancy, BinStockSlot, HandlingUnit, PickWave, PutawaySuggestion,
    ShipmentManifest,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::workspace::ErpStateSnapshot;

fn default_schema_version() -> u32 {
    1
}

fn default_fiscal_year() -> i32 {
    2026
}

/// Catalog entry persisted in `state/phase2_state.json` (or discovered under `<workspace>/docs/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedPdfDoc {
    pub kind: String,
    pub filename: String,
    pub title: String,
    pub bytes: usize,
    pub reference_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<CompanyCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_xml_name: Option<String>,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WmsPhase2Snapshot {
    #[serde(default)]
    pub bins: Vec<BinLocation>,
    #[serde(default)]
    pub slots: Vec<BinStockSlot>,
    #[serde(default)]
    pub occupancies: Vec<BinOccupancy>,
    #[serde(default)]
    pub putaway_suggestions: Vec<PutawaySuggestion>,
    #[serde(default)]
    pub waves: Vec<PickWave>,
    #[serde(default)]
    pub handling_units: Vec<HandlingUnit>,
    #[serde(default)]
    pub manifests: Vec<ShipmentManifest>,
    #[serde(default)]
    pub conservation_verified: bool,
    #[serde(default)]
    pub wms_event_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MesDispatchedItemView {
    pub station_id: StationId,
    pub item: StationQueueItem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MesStationOverlayRecord {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    pub scene_mesh_filename: String,
    pub overlay: StepClearanceOverlay,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MesPhase2Snapshot {
    #[serde(default)]
    pub stations: Vec<MesStation>,
    #[serde(default)]
    pub dispatch_items: Vec<MesDispatchedItemView>,
    #[serde(default)]
    pub clearance_overlays: Vec<MesStationOverlayRecord>,
    #[serde(default)]
    pub executions: Vec<OperationExecution>,
    #[serde(default)]
    pub genealogy_links: Vec<GenealogyLink>,
    #[serde(default)]
    pub frozen_as_built: Vec<CompletedUnitHandoff>,
    #[serde(default)]
    pub mes_event_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MaintenancePhase2Snapshot {
    #[serde(default)]
    pub equipment: Vec<Equipment>,
    #[serde(default)]
    pub meter_readings: Vec<MeterReading>,
    #[serde(default)]
    pub pm_plans: Vec<PmPlan>,
    #[serde(default)]
    pub orders: Vec<MaintenanceOrder>,
    #[serde(default)]
    pub due_evaluations: Vec<PmDueEvaluation>,
    #[serde(default)]
    pub pm_event_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedWireFile {
    pub protocol: String,
    pub message_type: String,
    pub filename: String,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<CompanyCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    #[serde(default)]
    pub roundtrip_verified: bool,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WirePhase2Snapshot {
    #[serde(default)]
    pub files: Vec<GeneratedWireFile>,
    #[serde(default)]
    pub odata_endpoints: Vec<String>,
}

/// Optional Phase 2 operational snapshot loaded from `<workspace>/state/phase2_state.json`.
///
/// Falls back cleanly to live defaults when opening a bare or Tier 1 workspace without
/// `phase2_state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Phase2StateSnapshot {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default = "default_fiscal_year")]
    pub fiscal_year: i32,
    #[serde(default)]
    pub docs: Vec<GeneratedPdfDoc>,
    #[serde(default)]
    pub wms: WmsPhase2Snapshot,
    #[serde(default)]
    pub mes: MesPhase2Snapshot,
    #[serde(default)]
    pub maintenance: MaintenancePhase2Snapshot,
    #[serde(default)]
    pub wire: WirePhase2Snapshot,
}

impl Default for Phase2StateSnapshot {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            workspace_name: String::new(),
            fiscal_year: default_fiscal_year(),
            docs: Vec::new(),
            wms: WmsPhase2Snapshot::default(),
            mes: MesPhase2Snapshot::default(),
            maintenance: MaintenancePhase2Snapshot::default(),
            wire: WirePhase2Snapshot {
                files: Vec::new(),
                odata_endpoints: default_odata_endpoints(),
            },
        }
    }
}

pub fn default_odata_endpoints() -> Vec<String> {
    vec![
        "/sap/opu/odata4/bomcad/$metadata".into(),
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product".into(),
        "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM".into(),
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder".into(),
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder".into(),
        "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader".into(),
    ]
}

impl Phase2StateSnapshot {
    /// Loads optional `<workspace>/state/phase2_state.json` and discovers any workspace PDFs
    /// (`<workspace>/docs/*.pdf`) and wire payloads (`<workspace>/wire/*`).
    pub fn load_from_workspace(workspace: &Path) -> Result<Self> {
        let state_path = workspace.join("state").join("phase2_state.json");
        let mut snap = if state_path.is_file() {
            let raw = fs::read_to_string(&state_path)
                .with_context(|| format!("reading {}", state_path.display()))?;
            serde_json::from_str::<Self>(&raw)
                .with_context(|| format!("parsing {}", state_path.display()))?
        } else {
            Self::default()
        };

        if snap.wire.odata_endpoints.is_empty() {
            snap.wire.odata_endpoints = default_odata_endpoints();
        }

        discover_workspace_docs(workspace, &mut snap.docs);
        discover_workspace_wire_files(workspace, &mut snap.wire.files);
        Ok(snap)
    }
}

fn discover_workspace_docs(workspace: &Path, docs: &mut Vec<GeneratedPdfDoc>) {
    let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let Some(docs_dir) = crate::state::verify_confined_real_dir(&canon_ws.join("docs"), &canon_ws)
    else {
        return;
    };
    let known: BTreeSet<String> = docs
        .iter()
        .map(|d| normalize_rel_prefix(&d.filename, "docs/").to_string())
        .collect();
    let Ok(entries) = fs::read_dir(&docs_dir) else {
        return;
    };
    let mut filenames: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let meta = fs::symlink_metadata(&p).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            let canon = fs::canonicalize(&p).ok()?;
            if !canon.starts_with(&canon_ws) || !canon.starts_with(&docs_dir) {
                return None;
            }
            if p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("pdf"))
            {
                p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
            } else {
                None
            }
        })
        .collect();
    filenames.sort();

    for fname in filenames {
        if known.contains(&fname) {
            continue;
        }
        let lower = fname.to_ascii_lowercase();
        let kind = if lower.contains("hybrid") || lower.contains("facturx") {
            "hybrid-facturx"
        } else if lower.contains("packing") {
            "packing-slip"
        } else if lower.contains("commercial") {
            "commercial-invoice"
        } else if lower.contains("coc") {
            "coc"
        } else if lower.contains("traveler") {
            "traveler"
        } else if lower.starts_with("po-") || lower.contains("purchase-order") {
            "po"
        } else {
            "pdf"
        };
        let bytes = fs::metadata(docs_dir.join(&fname))
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        let stem = Path::new(&fname)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&fname)
            .to_string();
        docs.push(GeneratedPdfDoc {
            kind: kind.to_string(),
            filename: format!("docs/{fname}"),
            title: format!("Document {stem}"),
            bytes,
            reference_id: stem,
            company: None,
            plant: None,
            embedded_xml_name: (kind == "hybrid-facturx").then(|| "factur-x.xml".to_string()),
            verified: true,
        });
    }
}

fn discover_workspace_wire_files(workspace: &Path, files: &mut Vec<GeneratedWireFile>) {
    let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let Some(wire_dir) = crate::state::verify_confined_real_dir(&canon_ws.join("wire"), &canon_ws)
    else {
        return;
    };
    let known: BTreeSet<String> = files
        .iter()
        .map(|f| normalize_rel_prefix(&f.filename, "wire/").to_string())
        .collect();
    let Ok(entries) = fs::read_dir(&wire_dir) else {
        return;
    };
    let mut filenames: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let meta = fs::symlink_metadata(&p).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            let canon = fs::canonicalize(&p).ok()?;
            if !canon.starts_with(&canon_ws) || !canon.starts_with(&wire_dir) {
                return None;
            }
            p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
        })
        .collect();
    filenames.sort();

    for fname in filenames {
        if known.contains(&fname) {
            continue;
        }
        let lower = fname.to_ascii_lowercase();
        let (protocol, message_type) = if lower.contains("850") {
            ("x12", "850")
        } else if lower.contains("855") {
            ("x12", "855")
        } else if lower.contains("856") {
            ("x12", "856")
        } else if lower.contains("810") {
            ("x12", "810")
        } else if lower.contains("matmas") {
            ("idoc", "MATMAS05")
        } else if lower.contains("bommat") {
            ("idoc", "BOMMAT04")
        } else if lower.contains("orders") {
            ("idoc", "ORDERS05")
        } else if lower.contains("invoic") {
            ("idoc", "INVOIC02")
        } else if lower.ends_with(".edi") || lower.ends_with(".x12") {
            ("x12", "X12")
        } else if lower.ends_with(".xml") || lower.ends_with(".idoc") {
            ("idoc", "IDOC")
        } else {
            continue;
        };
        let bytes = fs::metadata(wire_dir.join(&fname))
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        files.push(GeneratedWireFile {
            protocol: protocol.to_string(),
            message_type: message_type.to_string(),
            filename: format!("wire/{fname}"),
            bytes,
            company: None,
            plant: None,
            roundtrip_verified: false,
            summary: format!("Discovered {protocol} {message_type} sample ({fname})"),
        });
    }
}

pub fn normalize_rel_prefix<'a>(raw: &'a str, prefix: &str) -> &'a str {
    let trimmed = raw.trim();
    let backslash_prefix = prefix.replace('/', "\\");
    trimmed
        .strip_prefix(prefix)
        .or_else(|| trimmed.strip_prefix(backslash_prefix.as_str()))
        .unwrap_or(trimmed)
}

// ============================================================================
// Live SAP S/4HANA + Business One CSV Loader & OData v4 Hydration
// ============================================================================

fn read_opt_file(dir: &Path, name: &str) -> Option<String> {
    let p = dir.join(name);
    if p.is_file() {
        fs::read_to_string(p).ok()
    } else {
        None
    }
}

/// Loads a live [`S4Extract`] from `<workspace>/sap/s4/*.csv` when present on disk.
pub fn load_s4_extract_from_workspace(
    workspace: &Path,
    snapshot: &ErpStateSnapshot,
) -> Option<S4Extract> {
    let s4_dir = workspace.join("sap").join("s4");
    if !s4_dir.is_dir() {
        return None;
    }

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);
    for co in &snapshot.companies {
        if co.erp_origin != ErpOrigin::SapBusinessOne {
            s4 = s4.with_company(co.code.clone(), co.functional_currency);
        }
    }
    for pl in &snapshot.plants {
        let is_b1 = snapshot
            .companies
            .iter()
            .any(|c| c.code == pl.company && c.erp_origin == ErpOrigin::SapBusinessOne);
        if !is_b1 {
            s4 = s4.with_plant(pl.id.clone(), pl.company.clone());
        }
    }
    // Standard VoltTrack / B1 intercompany customer mapping fallback
    if let Some(b1_co) = snapshot
        .companies
        .iter()
        .find(|c| c.erp_origin == ErpOrigin::SapBusinessOne)
    {
        s4 = s4.with_customer_entity(
            format!("CUST-IC-{}", b1_co.code),
            b1_co.code.clone(),
        );
    }

    let mut loaded_any = false;
    if let Some(raw) = read_opt_file(&s4_dir, "MARA.csv")
        && let Ok(rows) = S4Extract::parse_mara_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.mara = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "MARC.csv")
        && let Ok(rows) = S4Extract::parse_marc_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.marc = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "MARD.csv")
        && let Ok(rows) = S4Extract::parse_mard_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.mard = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "MBEW.csv")
        && let Ok(rows) = S4Extract::parse_mbew_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.mbew = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "STKO.csv")
        && let Ok(rows) = S4Extract::parse_stko_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.stko = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "STPO.csv")
        && let Ok(rows) = S4Extract::parse_stpo_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.stpo = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "PLKO.csv")
        && let Ok(rows) = S4Extract::parse_plko_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.plko = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "PLPO.csv")
        && let Ok(rows) = S4Extract::parse_plpo_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.plpo = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "EKKO.csv")
        && let Ok(rows) = S4Extract::parse_ekko_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.ekko = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "EKPO.csv")
        && let Ok(rows) = S4Extract::parse_ekpo_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.ekpo = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "AFKO.csv")
        && let Ok(rows) = S4Extract::parse_afko_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.afko = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "VBAK.csv")
        && let Ok(rows) = S4Extract::parse_vbak_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.vbak = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "VBAP.csv")
        && let Ok(rows) = S4Extract::parse_vbap_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.vbap = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "MB51.csv")
        && let Ok(rows) = S4Extract::parse_mb51_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.mb51 = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "ACDOCA.csv")
        && let Ok(rows) = S4Extract::parse_acdoca_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        s4.acdoca = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "LOVC_TABLES.csv")
        && let Ok(rows) = S4Extract::parse_variant_tables_csv(&raw)
    {
        s4.variant_tables = rows;
    }
    if let Some(raw) = read_opt_file(&s4_dir, "LOVC_DEPS.csv")
        && let Ok(rows) = S4Extract::parse_variant_deps_csv(&raw)
    {
        s4.variant_deps = rows;
    }

    if !loaded_any {
        return None;
    }

    // Infer company & plant mappings from loaded S/4 rows if not already populated.
    for row in &s4.ekko {
        if !row.bukrs.is_empty() && !s4.companies.contains_key(&CompanyCode::new(&row.bukrs)) {
            let ccy = Currency::new(&row.waers).unwrap_or(Currency::USD);
            s4.companies.insert(CompanyCode::new(&row.bukrs), ccy);
        }
    }
    for row in &s4.marc {
        if !row.werks.is_empty() && !s4.plant_to_company.contains_key(&PlantId::new(&row.werks)) {
            let inferred_co = if row.werks.starts_with("DE") {
                CompanyCode::new("DE01")
            } else if row.werks.starts_with("MX") {
                CompanyCode::new("MX01")
            } else {
                s4.companies
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| CompanyCode::new("US01"))
            };
            s4.plant_to_company
                .insert(PlantId::new(&row.werks), inferred_co);
        }
    }
    if !s4.customer_to_entity.contains_key("CUST-IC-MX01")
        && s4.vbak.iter().any(|v| v.kunnr == "CUST-IC-MX01")
    {
        s4.customer_to_entity
            .insert("CUST-IC-MX01".into(), CompanyCode::new("MX01"));
    }

    Some(s4)
}

/// Loads a live [`B1Extract`] from `<workspace>/sap/b1/*.csv` when present on disk.
pub fn load_b1_extract_from_workspace(
    workspace: &Path,
    snapshot: &ErpStateSnapshot,
) -> Option<B1Extract> {
    let b1_dir = workspace.join("sap").join("b1");
    if !b1_dir.is_dir() {
        return None;
    }

    let b1_company = snapshot
        .companies
        .iter()
        .find(|c| c.erp_origin == ErpOrigin::SapBusinessOne)
        .map(|c| (c.code.clone(), c.functional_currency))
        .unwrap_or_else(|| (CompanyCode::new("MX01"), Currency::MXN));
    let b1_plant = snapshot
        .plants
        .iter()
        .find(|p| p.company == b1_company.0)
        .map(|p| p.id.clone())
        .unwrap_or_else(|| PlantId::new("MX-01"));

    let mut b1 = B1Extract::new(b1_company.0, b1_plant, b1_company.1);
    let mut loaded_any = false;

    if let Some(raw) = read_opt_file(&b1_dir, "OITM.csv")
        && let Ok(rows) = B1Extract::parse_oitm_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.oitm = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OITT.csv")
        && let Ok(rows) = B1Extract::parse_oitt_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.oitt = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "ITT1.csv")
        && let Ok(rows) = B1Extract::parse_itt1_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.itt1 = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OCRD.csv")
        && let Ok(rows) = B1Extract::parse_ocrd_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.ocrd = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "ORDR.csv")
        && let Ok(rows) = B1Extract::parse_ordr_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.ordr = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "RDR1.csv")
        && let Ok(rows) = B1Extract::parse_rdr1_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.rdr1 = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OPOR.csv")
        && let Ok(rows) = B1Extract::parse_opor_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.opor = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "POR1.csv")
        && let Ok(rows) = B1Extract::parse_por1_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.por1 = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OJDT.csv")
        && let Ok(rows) = B1Extract::parse_ojdt_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.ojdt = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "JDT1.csv")
        && let Ok(rows) = B1Extract::parse_jdt1_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.jdt1 = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OITW.csv")
        && let Ok(rows) = B1Extract::parse_oitw_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.oitw = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OIGN.csv")
        && let Ok(rows) = B1Extract::parse_oign_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.oign = rows;
    }
    if let Some(raw) = read_opt_file(&b1_dir, "OIGE.csv")
        && let Ok(rows) = B1Extract::parse_oige_csv(&raw)
    {
        loaded_any |= !rows.is_empty();
        b1.oige = rows;
    }

    if !loaded_any { None } else { Some(b1) }
}

/// Builds a live [`SapLandscapeSnapshot`] from `<workspace>/sap/s4/*.csv` and `<workspace>/sap/b1/*.csv`.
pub fn load_sap_landscape_from_workspace(
    workspace: &Path,
    snapshot: &ErpStateSnapshot,
) -> Option<SapLandscapeSnapshot> {
    let s4 = load_s4_extract_from_workspace(workspace, snapshot);
    let b1 = load_b1_extract_from_workspace(workspace, snapshot);
    if s4.is_none() && b1.is_none() {
        return None;
    }
    let (_, fy_end) = snapshot.fiscal_year_range();
    let as_of = NaiveDate::from_ymd_opt(snapshot.fiscal_year, 12, 15).unwrap_or(fy_end);
    let mut ls = SapLandscapeSnapshot::new(
        format!("{}-SAP-LIVE", snapshot.workspace_name.replace(' ', "-")),
        as_of,
    )
    .with_fx_table(snapshot.fx_table());
    if let Some(s) = s4 {
        ls = ls.with_s4(s);
    }
    if let Some(b) = b1 {
        ls = ls.with_b1(b);
    }
    Some(ls)
}

/// Hydrates a live [`ODataDataset`] for `/sap/opu/odata4/bomcad/...` directly from workspace
/// SAP S/4HANA extracts (`sap/s4/*.csv`), `ErpStateSnapshot`, and live `EventStore` stock events.
pub fn build_live_odata_dataset(
    workspace: &Path,
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
) -> Arc<ODataDataset> {
    let s4_opt = load_s4_extract_from_workspace(workspace, snapshot);
    let has_s4_products = s4_opt.as_ref().is_some_and(|s| !s.mara.is_empty());
    let has_s4_boms = s4_opt.as_ref().is_some_and(|s| !s.stko.is_empty());
    let has_s4_matdocs = s4_opt.as_ref().is_some_and(|s| !s.mb51.is_empty());

    let mut seen_pos: BTreeSet<String> = BTreeSet::new();
    let mut seen_sos: BTreeSet<String> = BTreeSet::new();

    let ds = match &s4_opt {
        Some(s4) => {
            for po in &s4.ekko {
                seen_pos.insert(po.ebeln.clone());
            }
            for so in &s4.vbak {
                seen_sos.insert(so.vbeln.clone());
            }
            ODataDataset::from_s4_extract(s4)
        }
        None => ODataDataset::new(),
    };

    // Merge live BOMCAD PurchaseOrders and SalesOrders not already present from S/4 CSVs.
    for po in &snapshot.purchase_orders {
        if seen_pos.insert(po.id.clone()) {
            ds.insert_bomcad_purchase_order(po);
        }
    }
    for so in &snapshot.sales_orders {
        if seen_sos.insert(so.id.clone()) {
            ds.insert_bomcad_sales_order(so);
        }
    }

    // Replay persisted OData sales orders (`sales_order.odata_created`) so POST A_SalesOrder
    // survives server restarts cleanly.
    if let Ok(so_events) = store.query(&EventFilter {
        aggregate_type: Some("sales_order".into()),
        event_type: Some("sales_order.odata_created".into()),
        ..Default::default()
    }) {
        for ev in so_events {
            if let Ok(entity) = serde_json::from_value::<SalesOrderEntity>(ev.payload) {
                let plant_ok = if entity.plant.trim().is_empty() {
                    true
                } else {
                    let hdr_pl = PlantId::new(entity.plant.trim());
                    let owner_ok = snapshot
                        .company_for_plant(&hdr_pl)
                        .is_none_or(|owner_co| owner_co == ev.company);
                    owner_ok
                        && ev
                            .plant
                            .as_ref()
                            .is_some_and(|p| p.as_str() == entity.plant.trim())
                };
                let items_plant_ok = entity.to_item.iter().all(|it| {
                    let ip = it.production_plant.trim();
                    if ip.is_empty() {
                        return true;
                    }
                    let item_pl = PlantId::new(ip);
                    if let Some(owner_co) = snapshot.company_for_plant(&item_pl) {
                        owner_co == ev.company
                    } else {
                        ev.plant
                            .as_ref()
                            .is_none_or(|ev_pl| ip == ev_pl.as_str())
                    }
                });
                if entity.sales_organization.trim() == ev.company.as_str()
                    && plant_ok
                    && items_plant_ok
                    && seen_sos.insert(entity.sales_order.clone())
                {
                    ds.add_sales_order(entity);
                }
            }
        }
    }

    // Hydrate A_Product & MaterialBOM from live MRP master when S/4 MARA/STKO CSVs are absent.
    if let Some(mrp) = &snapshot.mrp_input {
        if !has_s4_products {
            let mut by_part: BTreeMap<&PartId, Vec<&bomcad_mrp::MrpPart>> = BTreeMap::new();
            for p in &mrp.parts {
                by_part.entry(&p.part_id).or_default().push(p);
            }
            for (part_id, plant_rows) in by_part {
                let first = plant_rows[0];
                let to_plant: Vec<ProductPlantEntity> = plant_rows
                    .iter()
                    .map(|p| ProductPlantEntity {
                        product: part_id.as_str().to_string(),
                        plant: p.plant.as_str().to_string(),
                        mrp_type: "PD".into(),
                        planned_delivery_days: p.lead_days,
                        safety_stock_qty: p.safety_stock,
                        procurement_type: match p.make_or_buy {
                            bomcad_mrp::MakeOrBuy::Make => "E".into(),
                            bomcad_mrp::MakeOrBuy::Buy => "F".into(),
                            bomcad_mrp::MakeOrBuy::Transfer { .. } => "F".into(),
                        },
                        special_procurement_type: String::new(),
                        is_phantom: false,
                    })
                    .collect();
                let product_type = match first.make_or_buy {
                    bomcad_mrp::MakeOrBuy::Make => "FERT",
                    bomcad_mrp::MakeOrBuy::Buy => "ROH",
                    bomcad_mrp::MakeOrBuy::Transfer { .. } => "HALB",
                };
                ds.add_product(ProductEntity {
                    product: part_id.as_str().to_string(),
                    product_type: product_type.into(),
                    base_unit: "EA".into(),
                    product_description: format!("BOMCAD Part {}", part_id),
                    gross_weight: Decimal::ONE,
                    weight_unit: "KG".into(),
                    plant: first.plant.as_str().to_string(),
                    mrp_type: "PD".into(),
                    planned_delivery_days: first.lead_days,
                    safety_stock_qty: first.safety_stock,
                    is_phantom: false,
                    to_plant,
                });
            }
        }

        if !has_s4_boms {
            let mut edges_by_parent: BTreeMap<&PartId, Vec<&bomcad_mrp::BomEdge>> = BTreeMap::new();
            for edge in &mrp.bom_edges {
                edges_by_parent.entry(&edge.parent).or_default().push(edge);
            }
            for (idx, (parent, edges)) in edges_by_parent.into_iter().enumerate() {
                let stlnr = format!("BOM-{:04}", idx + 1);
                let plant = mrp
                    .parts
                    .iter()
                    .find(|p| &p.part_id == parent)
                    .map(|p| p.plant.as_str().to_string())
                    .unwrap_or_else(|| "US-01".into());
                let items: Vec<MaterialBomItemEntity> = edges
                    .iter()
                    .enumerate()
                    .map(|(i, e)| MaterialBomItemEntity {
                        bill_of_material: stlnr.clone(),
                        item_node_number: format!("{:08}", i + 1),
                        item_number: format!("{:04}", (i + 1) * 10),
                        component: e.child.as_str().to_string(),
                        quantity: e.qty_per,
                        unit: "EA".into(),
                        is_phantom_item: false,
                        validity_start_date: None,
                        validity_end_date: None,
                    })
                    .collect();
                ds.add_bom(MaterialBomEntity {
                    bill_of_material: stlnr,
                    material: parent.as_str().to_string(),
                    plant,
                    bom_usage: "1".into(),
                    bom_variant: "01".into(),
                    header_base_qty: Decimal::ONE,
                    header_base_unit: "EA".into(),
                    validity_start_date: None,
                    validity_end_date: None,
                    to_bill_of_material_item: items,
                });
            }
        }
    }

    // Hydrate A_MaterialDocumentHeader from live EventStore stock movements if MB51 CSV is absent.
    if !has_s4_matdocs {
        if let Ok(stock_events) = store.query(&EventFilter {
            aggregate_type: Some("stock".into()),
            limit: Some(250),
            ..Default::default()
        }) {
            for (idx, ev) in stock_events.iter().enumerate() {
                if let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) {
                    let mblnr = format!("MDOC-{:06}", idx + 1);
                    let plant_str = ev
                        .plant
                        .as_ref()
                        .map(|pl| pl.as_str().to_string())
                        .unwrap_or_default();
                    let sap_code = p.movement_type.sap_code().to_string();
                    let dc = if p.base_qty.is_sign_negative() { "H" } else { "S" };
                    let storage_loc = p
                        .dest_key
                        .as_ref()
                        .or(p.source_key.as_ref())
                        .map(|k| k.storage_location.as_str().to_string())
                        .unwrap_or_default();
                    ds.add_material_document(MaterialDocumentHeaderEntity {
                        material_document: mblnr.clone(),
                        material_document_year: p.posting_date.format("%Y").to_string(),
                        posting_date: p.posting_date,
                        document_date: p.posting_date,
                        goods_movement_code: match sap_code.as_str() {
                            "101" | "102" => "01".into(),
                            "261" | "262" => "03".into(),
                            "301" | "311" => "04".into(),
                            "601" | "602" => "06".into(),
                            _ => "05".into(),
                        },
                        reference_document: p.reference.clone(),
                        plant: plant_str.clone(),
                        to_material_document_item: vec![MaterialDocumentItemEntity {
                            material_document: mblnr,
                            material_document_item: "0001".into(),
                            goods_movement_type: sap_code,
                            material: p.part_id.as_str().to_string(),
                            plant: plant_str,
                            storage_location: storage_loc,
                            quantity_in_entry_unit: p.base_qty.abs(),
                            entry_unit: p.base_unit.un_cefact_code().to_string(),
                            amount_in_company_currency: p.total_value.abs(),
                            company_code_currency: p.currency.as_str().to_string(),
                            debit_credit_code: dc.into(),
                            purchase_order: String::new(),
                            manufacturing_order: String::new(),
                        }],
                    });
                }
            }
        }
    }

    Arc::new(ds)
}

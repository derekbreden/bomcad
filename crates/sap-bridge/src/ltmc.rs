//! SAP `LTMC` (Legacy Transfer Migration Cockpit) Live Cutover Staging & Pre-Check Engine.
//!
//! Turns SAP shadow-diff auditing into an actionable cutover pipeline across both:
//! - **SAP S/4HANA / R/3 extracts (`s4_dir`)**: `MARA`, `MARC` (full MRP 1–4 parameters),
//!   optional `MBEW`, `STKO`/`STPO`, `CRHD`, `PLKO`/`PLPO`, `LFA1`, and `EINA`.
//! - **SAP Business One extracts (`b1_dir`)**: `OITM`, `OITT`/`ITT1`, and `OCRD`.
//!
//! Runs [`run_shadow_audit`] FIRST as a pre-check gate, classifies blocking `Critical`/`Error`
//! findings separately from non-blocking `Warning` findings, normalizes clean records into
//! strongly-typed [`LtmcMasterBundle`] entries (preserving full SAP MRP 1–4 parameters and
//! `EINA` Purchasing Info Record price breaks), and delivers them through [`LtmcMasterSink`]
//! (implemented against `bomcad_master::MasterStore` in `bomcad-wire::cutover_sap_to_master`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpOrigin, ErpResult, PartId, PlantId, Revision, Unit,
    VendorId,
};

use crate::audit::{
    AnomalySeverity, AuditSummary, SapLandscapeSnapshot, ShadowAnomaly, canonical_sku_key,
    run_shadow_audit,
};
use crate::b1::{B1Extract, Itt1Row, OcrdRow, OitmRow, OittRow};
use crate::s4::{
    MaraRow, MarcRow, MbewRow, PlkoRow, PlpoRow, S4Extract, StkoRow, StpoRow,
    normalize_company_code,
};
use crate::serde_helpers::{
    default_one_decimal, parse_csv_rows, parse_json_rows, sap_decimal_one, sap_decimal_zero,
    sap_opt_date, sap_opt_decimal, sap_u32_zero,
};

// ============================================================================
// Additional SAP S/4HANA LTMC Table Schemas (MARC MRP 1-4, CRHD, LFA1, EINA)
// ============================================================================

fn default_cap_min() -> u32 {
    480
}

fn default_shifts() -> u8 {
    1
}

mod sap_u8_one {
    use serde::{Deserializer, Serializer, de};
    use std::fmt;

    pub fn serialize<S: Serializer>(val: &u8, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*val)
    }

    struct U8Visitor;
    impl<'de> de::Visitor<'de> for U8Visitor {
        type Value = u8;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a u8 or blank string")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            u8::try_from(v).map_err(|_| E::custom(format!("u8 overflow: {v}")))
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            u8::try_from(v).map_err(|_| E::custom(format!("negative u8: {v}")))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            if t.is_empty() {
                return Ok(1);
            }
            t.parse::<u8>()
                .map_err(|e| E::custom(format!("invalid u8 '{t}': {e}")))
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
        deserializer.deserialize_any(U8Visitor)
    }
}

fn default_labor_rate() -> Decimal {
    Decimal::from(85)
}

fn default_machine_rate() -> Decimal {
    Decimal::from(65)
}

/// Extended `MARC` row capturing full SAP MRP 1–4 parameters alongside core `MarcRow` fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarcMrpRow {
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    /// MRP 1: MRP Type (`PD`, `VB`, `ND`).
    #[serde(rename = "DISMM", default)]
    pub dismm: String,
    /// MRP 1: MRP Controller (`DISPO`).
    #[serde(rename = "DISPO", default)]
    pub dispo: String,
    /// MRP 3: Planning Strategy Group (`10`, `20`, `40`).
    #[serde(rename = "STRGR", default)]
    pub strgr: String,
    /// MRP 1: Lot-Sizing Procedure (`EX`, `FX`, `HB`, `MB`, `WB`, `PK`).
    #[serde(rename = "DISLS", default)]
    pub disls: String,
    /// MRP 1: Fixed Lot Size (`BSTFE`).
    #[serde(rename = "BSTFE", default, with = "sap_opt_decimal")]
    pub bstfe: Option<Decimal>,
    /// MRP 1: Minimum Lot Size (`BSTMI`).
    #[serde(rename = "BSTMI", default, with = "sap_opt_decimal")]
    pub bstmi: Option<Decimal>,
    /// MRP 1: Maximum Lot Size (`BSTMA`).
    #[serde(rename = "BSTMA", default, with = "sap_opt_decimal")]
    pub bstma: Option<Decimal>,
    /// MRP 1: Rounding Value (`BSTRF`).
    #[serde(rename = "BSTRF", default, with = "sap_opt_decimal")]
    pub bstrf: Option<Decimal>,
    /// MRP 2: Planned Delivery Time in Days (`PLIFZ`).
    #[serde(rename = "PLIFZ", default, with = "sap_u32_zero")]
    pub plifz: u32,
    /// MRP 2: Safety Stock (`EISBE`).
    #[serde(rename = "EISBE", default, with = "sap_decimal_zero")]
    pub eisbe: Decimal,
    /// MRP 2: Safety Time in Workdays (`SHZET`).
    #[serde(rename = "SHZET", default, with = "sap_u32_zero")]
    pub shzet: u32,
    /// MRP 2: Goods Receipt Processing Time in Workdays (`WEBAZ`).
    #[serde(rename = "WEBAZ", default, with = "sap_u32_zero")]
    pub webaz: u32,
    /// MRP 1: Planning Time Fence in Workdays (`FXHOR`).
    #[serde(rename = "FXHOR", default, with = "sap_u32_zero")]
    pub fxhor: u32,
    /// MRP 1: Assembly Scrap Percentage (`AUSSS`).
    #[serde(rename = "AUSSS", default, with = "sap_decimal_zero")]
    pub ausss: Decimal,
    /// MRP 2: Procurement Type (`E` In-House, `F` External, `X` Both).
    #[serde(rename = "BESKZ", default)]
    pub beskz: String,
    /// MRP 2: Special Procurement Key (`30` Subcontract, `40` STO Transfer, `50` Phantom).
    #[serde(rename = "SOBSL", default)]
    pub sobsl: String,
    /// MRP 4: Discontinuation Date (`AUSDT`).
    #[serde(rename = "AUSDT", default, with = "sap_opt_date")]
    pub ausdt: Option<NaiveDate>,
    /// MRP 4: Follow-Up Material (`NFMAT`).
    #[serde(rename = "NFMAT", default)]
    pub nfmat: String,
    /// Optional donor / supplying plant for `SOBSL = 40` STO transfers.
    #[serde(rename = "SOURCE_PLANT", alias = "WRKST", default)]
    pub source_plant: String,
}

impl MarcMrpRow {
    pub fn to_core_marc(&self) -> MarcRow {
        MarcRow {
            matnr: self.matnr.clone(),
            werks: self.werks.clone(),
            dismm: self.dismm.clone(),
            plifz: self.plifz,
            eisbe: self.eisbe,
            beskz: self.beskz.clone(),
            sobsl: self.sobsl.clone(),
        }
    }
}

/// `CRHD` — SAP Work Center Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrhdRow {
    #[serde(rename = "ARBPL")]
    pub arbpl: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
    #[serde(rename = "KTEXT", default)]
    pub ktext: String,
    #[serde(rename = "VERWE", default)]
    pub verwe: String,
    #[serde(
        rename = "DAILY_CAP_MIN",
        alias = "KAPAZ",
        default = "default_cap_min",
        with = "sap_u32_zero"
    )]
    pub daily_cap_min: u32,
    #[serde(rename = "SHIFTS", default = "default_shifts", with = "sap_u8_one")]
    pub shifts: u8,
    #[serde(
        rename = "LABOR_RATE",
        alias = "LSTAR_RATE",
        default = "default_labor_rate",
        with = "sap_decimal_zero"
    )]
    pub labor_rate_per_hr: Decimal,
    #[serde(
        rename = "MACHINE_RATE",
        alias = "OH_RATE",
        default = "default_machine_rate",
        with = "sap_decimal_zero"
    )]
    pub machine_overhead_rate_per_hr: Decimal,
    #[serde(rename = "ALT_ARBPL", default)]
    pub alt_arbpl: String,
}

/// `LFA1` — SAP Supplier / Vendor Master (General Section).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lfa1Row {
    #[serde(rename = "LIFNR")]
    pub lifnr: String,
    #[serde(rename = "NAME1")]
    pub name1: String,
    #[serde(rename = "LAND1", default)]
    pub land1: String,
    #[serde(rename = "ORT01", default)]
    pub ort01: String,
    #[serde(rename = "REGIO", default)]
    pub regio: String,
    #[serde(rename = "PSTLZ", default)]
    pub pstlz: String,
    #[serde(rename = "STRAS", default)]
    pub stras: String,
    #[serde(rename = "STCD1", alias = "STCD2", default)]
    pub stcd1: String,
    #[serde(rename = "STCEG", default)]
    pub stceg: String,
    #[serde(rename = "WAERS", default)]
    pub waers: String,
    #[serde(rename = "ZTERM", default)]
    pub zterm: String,
    #[serde(rename = "SMTP_ADDR", default)]
    pub smtp_addr: String,
    #[serde(rename = "TELF1", default)]
    pub telf1: String,
    #[serde(rename = "VBUND", default)]
    pub vbund: String,
    #[serde(rename = "SUBCON", default)]
    pub subcon: String,
}

/// `EINA` (+ `EINE` purchasing org/plant fields) — SAP Purchasing Info Record (PIR).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EinaRow {
    #[serde(rename = "INFNR", default)]
    pub infnr: String,
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "LIFNR")]
    pub lifnr: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
    #[serde(rename = "MEINS", alias = "BPRME", default)]
    pub meins: String,
    #[serde(rename = "NETPR", default, with = "sap_decimal_zero")]
    pub netpr: Decimal,
    #[serde(
        rename = "PEINH",
        default = "default_one_decimal",
        with = "sap_decimal_one"
    )]
    pub peinh: Decimal,
    #[serde(rename = "WAERS", default)]
    pub waers: String,
    #[serde(
        rename = "MINBM",
        default = "default_one_decimal",
        with = "sap_decimal_one"
    )]
    pub minbm: Decimal,
    #[serde(rename = "APLFZ", default, with = "sap_u32_zero")]
    pub aplfz: u32,
}

/// Extended `PLPO` row supporting optional inline `MATNR`/`WERKS` when `PLKO` is omitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlpoLtmcRow {
    #[serde(rename = "PLNNR")]
    pub plnnr: String,
    #[serde(rename = "VORNR")]
    pub vornr: String,
    #[serde(rename = "ARBPL")]
    pub arbpl: String,
    #[serde(rename = "VGW01", default, with = "sap_decimal_zero")]
    pub vgw01: Decimal,
    #[serde(rename = "VGW02", default, with = "sap_decimal_zero")]
    pub vgw02: Decimal,
    #[serde(rename = "VGE01", default)]
    pub vge01: String,
    #[serde(rename = "VGE02", default)]
    pub vge02: String,
    #[serde(rename = "LTXA1", default)]
    pub ltxa1: String,
    #[serde(rename = "MATNR", default)]
    pub matnr: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
    #[serde(rename = "SUBCON", default)]
    pub subcon: String,
    #[serde(rename = "LIFNR", default)]
    pub lifnr: String,
    #[serde(rename = "OUTSIDE_MIN_LOT", default, with = "sap_opt_decimal")]
    pub outside_min_lot: Option<Decimal>,
    #[serde(rename = "OUTSIDE_PER_UNIT", default, with = "sap_opt_decimal")]
    pub outside_per_unit: Option<Decimal>,
}

impl PlpoLtmcRow {
    pub fn to_core_plpo(&self) -> PlpoRow {
        PlpoRow {
            plnnr: self.plnnr.clone(),
            vornr: self.vornr.clone(),
            arbpl: self.arbpl.clone(),
            vgw01: self.vgw01,
            vgw02: self.vgw02,
            vge01: self.vge01.clone(),
            vge02: self.vge02.clone(),
            ltxa1: self.ltxa1.clone(),
        }
    }
}

// ============================================================================
// Staged Canonical Master Records (1-to-1 with bomcad-master)
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LtmcItemKind {
    Manufactured,
    #[default]
    Purchased,
    RawBarStock,
    Service,
    NonInventory,
    Phantom,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LtmcMrpType {
    #[default]
    PD,
    VB,
    ND,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LtmcPlanningStrategy {
    #[default]
    MakeToStock10,
    MakeToOrder20,
    PlanningWithFinalAssembly40,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LtmcLotSizing {
    #[default]
    EX,
    FX,
    HB,
    MB,
    WB,
    PK,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LtmcSpecialProcurement {
    #[default]
    None,
    Subcontract30,
    StoTransfer40,
    Phantom50,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcPirBreak {
    #[serde(with = "rust_decimal::serde::str")]
    pub min_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price_6dp: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time_days: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcPlantMrpSettings {
    pub mrp_type: LtmcMrpType,
    pub mrp_controller: String,
    pub planning_strategy: LtmcPlanningStrategy,
    pub lot_sizing: LtmcLotSizing,
    pub fixed_lot_size: Option<Decimal>,
    pub min_lot_size: Option<Decimal>,
    pub max_lot_size: Option<Decimal>,
    pub rounding_value: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub safety_time_days: u32,
    pub gr_processing_days: u32,
    pub planning_time_fence_days: u32,
    pub lead_time_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub assembly_scrap_pct: Decimal,
    pub special_procurement: LtmcSpecialProcurement,
    pub source_plant: Option<PlantId>,
    pub discontinuation_date: Option<NaiveDate>,
    pub followup_item_id: Option<PartId>,
    pub preferred_vendor_id: Option<VendorId>,
    pub pir_price_breaks: Vec<LtmcPirBreak>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcItemRecord {
    pub id: PartId,
    pub company: CompanyCode,
    pub sku: String,
    pub name: String,
    pub description: String,
    pub kind: LtmcItemKind,
    pub base_unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_unit_cost_6dp: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub default_sell_price: Decimal,
    pub plant_mrp: BTreeMap<String, LtmcPlantMrpSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcBomLineRecord {
    pub component_item_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub component_scrap_pct: Decimal,
    pub is_phantom: bool,
    pub operation_seq: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcBomRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub parent_item_id: PartId,
    pub revision: Revision,
    pub alt_bom: String,
    pub valid_from: Option<NaiveDate>,
    pub valid_to: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_qty: Decimal,
    pub lines: Vec<LtmcBomLineRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcRoutingOpRecord {
    pub op_seq: u32,
    pub name: String,
    pub work_center_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_minutes_per_unit: Decimal,
    pub is_outside_process: bool,
    pub subcontract_vendor_id: Option<VendorId>,
    pub outside_min_lot_charge: Option<Decimal>,
    pub outside_per_unit_charge: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcRoutingRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub item_id: PartId,
    pub revision: Revision,
    pub ops: Vec<LtmcRoutingOpRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcWorkCenterRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub code: String,
    pub name: String,
    pub daily_capacity_minutes: u32,
    pub shifts_per_day: u8,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_rate_per_hr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_overhead_rate_per_hr: Decimal,
    pub alternate_wc_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcPostalAddress {
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    pub country_iso2: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcVendorRecord {
    pub id: VendorId,
    pub company: CompanyCode,
    pub code: String,
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub address: Option<LtmcPostalAddress>,
    pub currency: Currency,
    pub payment_terms_days: u16,
    pub tax_id_tin: Option<String>,
    pub is_subcontractor: bool,
    pub intercompany_partner: Option<CompanyCode>,
}

/// Complete normalized master-data cutover payload staged from SAP S/4HANA & B1 extracts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcMasterBundle {
    pub vendors: Vec<LtmcVendorRecord>,
    pub work_centers: Vec<LtmcWorkCenterRecord>,
    pub items: Vec<LtmcItemRecord>,
    pub boms: Vec<LtmcBomRecord>,
    pub routings: Vec<LtmcRoutingRecord>,
}

impl LtmcMasterBundle {
    pub fn counts(&self) -> LtmcEntityCounts {
        LtmcEntityCounts {
            vendors: self.vendors.len(),
            work_centers: self.work_centers.len(),
            items: self.items.len(),
            boms: self.boms.len(),
            routings: self.routings.len(),
        }
    }
}

// ============================================================================
// Cutover Options, Report, and MasterStore Sink Trait
// ============================================================================

/// Controls how [`stage_sap_ltmc_cutover`] and [`execute_sap_ltmc_cutover`] handle pre-check findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcCutoverOptions {
    /// When `true` (default), non-blocking `Warning` anomalies are reported but do not abort cutover.
    pub allow_warnings: bool,
    /// When `false` (default), any `Critical` or `Error` shadow-diff anomaly aborts cutover cleanly
    /// with 0 records imported. When `true`, offending record IDs are quarantined into
    /// `skipped_records` while clean records proceed.
    pub skip_blocked_entities: bool,
    /// When `true`, runs full parsing, pre-check, and staging without mutating the target store.
    pub dry_run: bool,
    /// Optional effective date for shadow audit evaluation (defaults to today UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_date: Option<NaiveDate>,
    /// Functional currency for the target company (defaults to `USD`).
    pub functional_currency: Currency,
}

impl Default for LtmcCutoverOptions {
    fn default() -> Self {
        Self {
            allow_warnings: true,
            skip_blocked_entities: false,
            dry_run: false,
            as_of_date: None,
            functional_currency: Currency::USD,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcEntityCounts {
    pub vendors: usize,
    pub work_centers: usize,
    pub items: usize,
    pub boms: usize,
    pub routings: usize,
}

impl LtmcEntityCounts {
    pub fn total(&self) -> usize {
        self.vendors + self.work_centers + self.items + self.boms + self.routings
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcSkippedRecord {
    pub entity_kind: String,
    pub record_id: String,
    pub reason: String,
}

/// Complete audit & import report returned by SAP `LTMC` live cutover execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LtmcCutoverReport {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub dry_run: bool,
    pub cutover_executed: bool,
    pub blocked: bool,
    pub s4_tables_loaded: Vec<String>,
    pub b1_tables_loaded: Vec<String>,
    pub precheck_summary: AuditSummary,
    pub blocking_errors: Vec<ShadowAnomaly>,
    pub warnings: Vec<ShadowAnomaly>,
    pub staged_counts: LtmcEntityCounts,
    pub imported_counts: LtmcEntityCounts,
    pub updated_counts: LtmcEntityCounts,
    pub skipped_records: Vec<LtmcSkippedRecord>,
}

/// Outcome of upserting one staged record into the target master store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LtmcWriteOutcome {
    Created,
    Updated,
}

/// Target persistence sink for SAP `LTMC` cutover (implemented over `bomcad_master::MasterStore`).
pub trait LtmcMasterSink {
    fn upsert_vendor(&mut self, record: &LtmcVendorRecord) -> ErpResult<LtmcWriteOutcome>;
    fn upsert_work_center(&mut self, record: &LtmcWorkCenterRecord) -> ErpResult<LtmcWriteOutcome>;
    fn upsert_item(&mut self, record: &LtmcItemRecord) -> ErpResult<LtmcWriteOutcome>;
    fn upsert_bom(&mut self, record: &LtmcBomRecord) -> ErpResult<LtmcWriteOutcome>;
    fn upsert_routing(&mut self, record: &LtmcRoutingRecord) -> ErpResult<LtmcWriteOutcome>;
}

// ============================================================================
// Directory Loader, Shadow-Diff Pre-Check, and Cutover Staging
// ============================================================================

/// Parses SAP S/4HANA (`s4_dir`) and/or SAP B1 (`b1_dir`) extract directories, runs the existing
/// [`run_shadow_audit`] pre-check gate, classifies blocking errors vs warnings, and stages clean
/// canonical master records ready for persistence.
pub fn stage_sap_ltmc_cutover(
    s4_dir: Option<&Path>,
    b1_dir: Option<&Path>,
    company: &str,
    plant: &str,
    options: &LtmcCutoverOptions,
) -> ErpResult<(LtmcMasterBundle, LtmcCutoverReport)> {
    let company_trim = company.trim();
    let plant_trim = plant.trim();
    if company_trim.is_empty() {
        return Err(ErpError::Validation("LTMC cutover company must not be empty".into()));
    }
    if plant_trim.is_empty() {
        return Err(ErpError::Validation("LTMC cutover plant must not be empty".into()));
    }
    if s4_dir.is_none() && b1_dir.is_none() {
        return Err(ErpError::Validation(
            "LTMC cutover requires at least one of s4_dir or b1_dir".into(),
        ));
    }

    let company_code = normalize_company_code(company_trim);
    let plant_id = PlantId::new(plant_trim);
    let as_of = options
        .as_of_date
        .unwrap_or_else(|| Utc::now().date_naive());

    let mut s4_tables_loaded = Vec::new();
    let mut b1_tables_loaded = Vec::new();

    // ---- 1. Load SAP S/4HANA extract directory ----
    let mut s4_extract: Option<S4Extract> = None;
    let mut marc_mrp_rows: Vec<MarcMrpRow> = Vec::new();
    let mut crhd_rows: Vec<CrhdRow> = Vec::new();
    let mut lfa1_rows: Vec<Lfa1Row> = Vec::new();
    let mut eina_rows: Vec<EinaRow> = Vec::new();
    let mut plpo_ltmc_rows: Vec<PlpoLtmcRow> = Vec::new();

    if let Some(dir) = s4_dir {
        if !dir.is_dir() {
            return Err(ErpError::Validation(format!(
                "s4_dir '{}' is not a readable directory",
                dir.display()
            )));
        }
        let mut ext = S4Extract::new(ErpOrigin::SapS4Hana)
            .with_company(company_code.clone(), options.functional_currency)
            .with_plant(plant_id.clone(), company_code.clone());

        if let Some((name, rows)) = load_table_file::<MaraRow>(dir, "MARA")? {
            s4_tables_loaded.push(name);
            ext.mara = rows;
        }
        if let Some((name, rows)) = load_table_file::<MarcMrpRow>(dir, "MARC")? {
            s4_tables_loaded.push(name);
            ext.marc = rows.iter().map(MarcMrpRow::to_core_marc).collect();
            for row in &rows {
                if !row.werks.trim().is_empty() {
                    ext.plant_to_company
                        .entry(PlantId::new(row.werks.trim()))
                        .or_insert_with(|| company_code.clone());
                }
            }
            marc_mrp_rows = rows;
        }
        if let Some((name, rows)) = load_table_file::<MbewRow>(dir, "MBEW")? {
            s4_tables_loaded.push(name);
            ext.mbew = rows;
        }
        if let Some((name, rows)) = load_table_file::<StkoRow>(dir, "STKO")? {
            s4_tables_loaded.push(name);
            ext.stko = rows;
        }
        if let Some((name, rows)) = load_table_file::<StpoRow>(dir, "STPO")? {
            s4_tables_loaded.push(name);
            ext.stpo = rows;
        }
        if let Some((name, rows)) = load_table_file::<PlkoRow>(dir, "PLKO")? {
            s4_tables_loaded.push(name);
            ext.plko = rows;
        }
        if let Some((name, rows)) = load_table_file::<PlpoLtmcRow>(dir, "PLPO")? {
            s4_tables_loaded.push(name);
            ext.plpo = rows.iter().map(PlpoLtmcRow::to_core_plpo).collect();
            plpo_ltmc_rows = rows;
        }
        if let Some((name, rows)) = load_table_file::<CrhdRow>(dir, "CRHD")? {
            s4_tables_loaded.push(name);
            crhd_rows = rows;
        }
        if let Some((name, rows)) = load_table_file::<Lfa1Row>(dir, "LFA1")? {
            s4_tables_loaded.push(name);
            lfa1_rows = rows;
        }
        if let Some((name, rows)) = load_table_file::<EinaRow>(dir, "EINA")? {
            s4_tables_loaded.push(name);
            eina_rows = rows;
        }
        s4_extract = Some(ext);
    }

    // ---- 2. Load SAP Business One extract directory ----
    let mut b1_extract: Option<B1Extract> = None;
    if let Some(dir) = b1_dir {
        if !dir.is_dir() {
            return Err(ErpError::Validation(format!(
                "b1_dir '{}' is not a readable directory",
                dir.display()
            )));
        }
        let mut ext = B1Extract::new(
            company_code.clone(),
            plant_id.clone(),
            options.functional_currency,
        );
        if let Some((name, rows)) = load_table_file::<OitmRow>(dir, "OITM")? {
            b1_tables_loaded.push(name);
            ext.oitm = rows;
        }
        if let Some((name, rows)) = load_table_file::<OittRow>(dir, "OITT")? {
            b1_tables_loaded.push(name);
            ext.oitt = rows;
        }
        if let Some((name, rows)) = load_table_file::<Itt1Row>(dir, "ITT1")? {
            b1_tables_loaded.push(name);
            ext.itt1 = rows;
        }
        if let Some((name, rows)) = load_table_file::<OcrdRow>(dir, "OCRD")? {
            b1_tables_loaded.push(name);
            ext.ocrd = rows;
        }
        b1_extract = Some(ext);
    }

    // ---- 3. Run existing sap-bridge shadow-diff anomaly pre-check ----
    let mut snapshot = SapLandscapeSnapshot::new(
        format!("LTMC-{company_code}-{plant_id}"),
        as_of,
    );
    if let Some(ref ext) = s4_extract {
        snapshot.s4_extracts.push(ext.clone());
    }
    if let Some(ref ext) = b1_extract {
        snapshot.b1_extracts.push(ext.clone());
    }
    let audit = run_shadow_audit(&snapshot);

    let mut blocking_errors = Vec::new();
    let mut warnings = Vec::new();
    for anomaly in audit.anomalies {
        match anomaly.severity {
            AnomalySeverity::Critical | AnomalySeverity::Error => blocking_errors.push(anomaly),
            AnomalySeverity::Warning => warnings.push(anomaly),
        }
    }

    let mut skipped_records = Vec::new();
    let blocked_keys: BTreeSet<String> = blocking_errors
        .iter()
        .map(|a| canonical_sku_key(&a.record_id))
        .collect();

    let mut bundle = LtmcMasterBundle::default();

    // ---- 4. Stage Vendors (S/4 LFA1 + B1 OCRD suppliers) ----
    let mut vendors_by_id: BTreeMap<String, LtmcVendorRecord> = BTreeMap::new();
    for row in &lfa1_rows {
        let code = row.lifnr.trim();
        if code.is_empty() {
            skipped_records.push(LtmcSkippedRecord {
                entity_kind: "vendor".into(),
                record_id: "<empty>".into(),
                reason: "LFA1 row missing LIFNR".into(),
            });
            continue;
        }
        let name = if row.name1.trim().is_empty() {
            code.to_string()
        } else {
            row.name1.trim().to_string()
        };
        let ccy = parse_currency_or(&row.waers, options.functional_currency);
        let addr = build_address(
            &row.stras,
            &row.ort01,
            &row.regio,
            &row.pstlz,
            &row.land1,
        );
        let tax_id = non_empty(&row.stceg).or_else(|| non_empty(&row.stcd1));
        vendors_by_id.insert(
            code.to_string(),
            LtmcVendorRecord {
                id: VendorId::new(code),
                company: company_code.clone(),
                code: code.to_string(),
                name,
                email: non_empty(&row.smtp_addr),
                phone: non_empty(&row.telf1),
                address: addr,
                currency: ccy,
                payment_terms_days: parse_payment_terms_days(&row.zterm),
                tax_id_tin: tax_id,
                is_subcontractor: is_truthy_sap_flag(&row.subcon),
                intercompany_partner: non_empty(&row.vbund)
                    .map(|c| normalize_company_code(&c)),
            },
        );
    }

    if let Some(ref b1) = b1_extract {
        for bp in &b1.ocrd {
            if !bp.is_supplier() {
                continue;
            }
            let code = bp.card_code.trim();
            if code.is_empty() {
                continue;
            }
            let name = if bp.card_name.trim().is_empty() {
                code.to_string()
            } else {
                bp.card_name.trim().to_string()
            };
            let ccy = parse_currency_or(&bp.currency, options.functional_currency);
            vendors_by_id
                .entry(code.to_string())
                .or_insert_with(|| LtmcVendorRecord {
                    id: VendorId::new(code),
                    company: company_code.clone(),
                    code: code.to_string(),
                    name,
                    email: None,
                    phone: None,
                    address: None,
                    currency: ccy,
                    payment_terms_days: 30,
                    tax_id_tin: non_empty(&bp.lic_trad_num),
                    is_subcontractor: false,
                    intercompany_partner: bp
                        .intercompany_entity()
                        .map(normalize_company_code),
                });
        }
    }

    // ---- 5. Stage Work Centers (S/4 CRHD + any PLPO.ARBPL referenced) ----
    let mut wcs_by_id: BTreeMap<String, LtmcWorkCenterRecord> = BTreeMap::new();
    for row in &crhd_rows {
        let code = row.arbpl.trim();
        if code.is_empty() {
            continue;
        }
        let wc_plant = non_empty(&row.werks)
            .map(PlantId::new)
            .unwrap_or_else(|| plant_id.clone());
        let name = if row.ktext.trim().is_empty() {
            code.to_string()
        } else {
            row.ktext.trim().to_string()
        };
        let cap = if row.daily_cap_min == 0 {
            480
        } else {
            row.daily_cap_min
        };
        let shifts = if row.shifts == 0 { 1 } else { row.shifts };
        let labor = if row.labor_rate_per_hr <= Decimal::ZERO {
            default_labor_rate()
        } else {
            row.labor_rate_per_hr
        };
        let machine = if row.machine_overhead_rate_per_hr < Decimal::ZERO {
            Decimal::ZERO
        } else {
            row.machine_overhead_rate_per_hr
        };
        wcs_by_id.insert(
            code.to_string(),
            LtmcWorkCenterRecord {
                id: code.to_string(),
                company: company_code.clone(),
                plant_id: wc_plant,
                code: code.to_string(),
                name,
                daily_capacity_minutes: cap,
                shifts_per_day: shifts,
                labor_rate_per_hr: labor,
                machine_overhead_rate_per_hr: machine,
                alternate_wc_id: non_empty(&row.alt_arbpl),
            },
        );
    }

    // ---- 6. Stage Items (S/4 MARA + MARC MRP 1-4 + MBEW + EINA PIRs + B1 OITM) ----
    let mut marc_by_mat: BTreeMap<String, Vec<&MarcMrpRow>> = BTreeMap::new();
    for m in &marc_mrp_rows {
        marc_by_mat
            .entry(canonical_sku_key(&m.matnr))
            .or_default()
            .push(m);
    }

    let mut mbew_by_mat: BTreeMap<String, Decimal> = BTreeMap::new();
    if let Some(ref s4) = s4_extract {
        for v in &s4.mbew {
            let price = v.effective_unit_price();
            if price > Decimal::ZERO {
                mbew_by_mat
                    .entry(canonical_sku_key(&v.matnr))
                    .or_insert(price);
            }
        }
    }

    let mut eina_by_mat: BTreeMap<String, Vec<&EinaRow>> = BTreeMap::new();
    for e in &eina_rows {
        eina_by_mat
            .entry(canonical_sku_key(&e.matnr))
            .or_default()
            .push(e);
    }

    let mut items_by_id: BTreeMap<String, LtmcItemRecord> = BTreeMap::new();
    if let Some(ref s4) = s4_extract {
        for mara in &s4.mara {
            let mat = mara.matnr.trim();
            if mat.is_empty() {
                continue;
            }
            let key = canonical_sku_key(mat);
            if options.skip_blocked_entities && blocked_keys.contains(&key) {
                skipped_records.push(LtmcSkippedRecord {
                    entity_kind: "item".into(),
                    record_id: mat.to_string(),
                    reason: "quarantined by shadow-diff pre-check error".into(),
                });
                continue;
            }
            let unit = match Unit::parse(&mara.meins) {
                Ok(u) => u,
                Err(_) => {
                    if options.skip_blocked_entities {
                        skipped_records.push(LtmcSkippedRecord {
                            entity_kind: "item".into(),
                            record_id: mat.to_string(),
                            reason: format!("invalid MARA.MEINS unit '{}'", mara.meins),
                        });
                        continue;
                    }
                    Unit::Ea
                }
            };

            let mut plant_mrp = BTreeMap::new();
            let mut is_phantom = false;
            if let Some(m_rows) = marc_by_mat.get(&key) {
                for mr in m_rows {
                    let pl = if mr.werks.trim().is_empty() {
                        plant_id.as_str().to_string()
                    } else {
                        mr.werks.trim().to_string()
                    };
                    let settings = build_plant_mrp_settings(mr);
                    if settings.special_procurement == LtmcSpecialProcurement::Phantom50 {
                        is_phantom = true;
                    }
                    plant_mrp.insert(pl, settings);
                }
            }

            // Attach EINA Purchasing Info Record breaks & preferred vendor to plant MRP views
            if let Some(pirs) = eina_by_mat.get(&key) {
                for pir in pirs {
                    let pl = if pir.werks.trim().is_empty() {
                        plant_id.as_str().to_string()
                    } else {
                        pir.werks.trim().to_string()
                    };
                    let entry = plant_mrp.entry(pl).or_default();
                    if entry.preferred_vendor_id.is_none() && !pir.lifnr.trim().is_empty() {
                        entry.preferred_vendor_id = Some(VendorId::new(pir.lifnr.trim()));
                    }
                    let peinh = if pir.peinh > Decimal::ZERO {
                        pir.peinh
                    } else {
                        Decimal::ONE
                    };
                    let unit_price_6dp = (pir.netpr / peinh).round_dp(6);
                    entry.pir_price_breaks.push(LtmcPirBreak {
                        min_qty: pir.minbm.max(Decimal::ONE),
                        unit_price_6dp,
                        currency: parse_currency_or(&pir.waers, options.functional_currency),
                        lead_time_days: if pir.aplfz > 0 { Some(pir.aplfz) } else { None },
                    });
                }
                for settings in plant_mrp.values_mut() {
                    settings
                        .pir_price_breaks
                        .sort_by(|a, b| a.min_qty.cmp(&b.min_qty));
                }
            }

            let kind = map_mtart_to_item_kind(&mara.mtart, is_phantom);
            let std_cost = mbew_by_mat
                .get(&key)
                .copied()
                .or_else(|| {
                    plant_mrp
                        .values()
                        .flat_map(|m| m.pir_price_breaks.iter())
                        .map(|p| p.unit_price_6dp)
                        .next()
                })
                .unwrap_or(Decimal::ZERO)
                .round_dp(6);
            let name = if mara.maktx.trim().is_empty() {
                mat.to_string()
            } else {
                mara.maktx.trim().to_string()
            };

            items_by_id.insert(
                mat.to_string(),
                LtmcItemRecord {
                    id: PartId::new(mat),
                    company: company_code.clone(),
                    sku: mat.to_string(),
                    name: name.clone(),
                    description: name,
                    kind,
                    base_unit: unit,
                    standard_unit_cost_6dp: std_cost,
                    default_sell_price: Decimal::ZERO,
                    plant_mrp,
                },
            );
        }
    }

    // Track B1 ItemCode -> canonical PartId (via U_CorpMatnr cross-ref when present)
    let mut b1_code_to_part: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ref b1) = b1_extract {
        for oitm in &b1.oitm {
            let item_code = oitm.item_code.trim();
            if item_code.is_empty() {
                continue;
            }
            let canonical_id = if !oitm.u_corp_matnr.trim().is_empty() {
                oitm.u_corp_matnr.trim().to_string()
            } else {
                item_code.to_string()
            };
            b1_code_to_part.insert(item_code.to_string(), canonical_id.clone());

            let key = canonical_sku_key(&canonical_id);
            if options.skip_blocked_entities
                && (blocked_keys.contains(&key)
                    || blocked_keys.contains(&canonical_sku_key(item_code)))
            {
                skipped_records.push(LtmcSkippedRecord {
                    entity_kind: "item".into(),
                    record_id: item_code.to_string(),
                    reason: "quarantined by shadow-diff pre-check error".into(),
                });
                continue;
            }

            if let Some(existing) = items_by_id.get_mut(&canonical_id) {
                // Ensure the B1 plant MRP view exists on the corporate item
                existing
                    .plant_mrp
                    .entry(plant_id.as_str().to_string())
                    .or_default();
                if existing.standard_unit_cost_6dp.is_zero() && oitm.avg_price > Decimal::ZERO {
                    existing.standard_unit_cost_6dp = oitm.avg_price.round_dp(6);
                }
            } else {
                let unit = Unit::parse(&oitm.invntry_uom).unwrap_or(Unit::Ea);
                let name = if oitm.item_name.trim().is_empty() {
                    canonical_id.clone()
                } else {
                    oitm.item_name.trim().to_string()
                };
                let mut plant_mrp = BTreeMap::new();
                plant_mrp.insert(plant_id.as_str().to_string(), LtmcPlantMrpSettings::default());
                items_by_id.insert(
                    canonical_id.clone(),
                    LtmcItemRecord {
                        id: PartId::new(&canonical_id),
                        company: company_code.clone(),
                        sku: canonical_id,
                        name: name.clone(),
                        description: name,
                        kind: LtmcItemKind::Purchased,
                        base_unit: unit,
                        standard_unit_cost_6dp: oitm.avg_price.round_dp(6),
                        default_sell_price: Decimal::ZERO,
                        plant_mrp,
                    },
                );
            }
        }
    }

    // ---- 7. Stage BOMs (S/4 STKO/STPO + B1 OITT/ITT1) ----
    let mut boms_by_id: BTreeMap<String, LtmcBomRecord> = BTreeMap::new();
    if let Some(ref s4) = s4_extract {
        let mut stpo_by_stlnr: BTreeMap<&str, Vec<&StpoRow>> = BTreeMap::new();
        for line in &s4.stpo {
            stpo_by_stlnr
                .entry(line.stlnr.trim())
                .or_default()
                .push(line);
        }
        for header in &s4.stko {
            let stlnr = header.stlnr.trim();
            let parent = header.matnr.trim();
            if stlnr.is_empty() || parent.is_empty() {
                continue;
            }
            if options.skip_blocked_entities
                && (blocked_keys.contains(&canonical_sku_key(parent))
                    || blocked_keys.contains(&canonical_sku_key(stlnr)))
            {
                skipped_records.push(LtmcSkippedRecord {
                    entity_kind: "bom".into(),
                    record_id: stlnr.to_string(),
                    reason: "quarantined by shadow-diff pre-check error".into(),
                });
                continue;
            }
            let bom_plant = non_empty(&header.werks)
                .map(PlantId::new)
                .unwrap_or_else(|| plant_id.clone());
            let alt_bom = if header.stlal.trim().is_empty() {
                "01".to_string()
            } else {
                header.stlal.trim().to_string()
            };
            let lines: Vec<LtmcBomLineRecord> = stpo_by_stlnr
                .get(stlnr)
                .map(|rows| {
                    rows.iter()
                        .map(|r| LtmcBomLineRecord {
                            component_item_id: PartId::new(r.idnrk.trim()),
                            qty_per: r.menge,
                            unit: Unit::parse(&r.meins).unwrap_or(Unit::Ea),
                            component_scrap_pct: Decimal::ZERO,
                            is_phantom: r.is_phantom(),
                            operation_seq: r.posnr.trim().parse::<u32>().ok(),
                        })
                        .collect()
                })
                .unwrap_or_default();

            boms_by_id.insert(
                stlnr.to_string(),
                LtmcBomRecord {
                    id: stlnr.to_string(),
                    company: company_code.clone(),
                    plant_id: bom_plant,
                    parent_item_id: PartId::new(parent),
                    revision: Revision::new("A"),
                    alt_bom,
                    valid_from: header.datuv,
                    valid_to: header.datub,
                    base_qty: if header.bmeng > Decimal::ZERO {
                        header.bmeng
                    } else {
                        Decimal::ONE
                    },
                    lines,
                },
            );
        }
    }

    if let Some(ref b1) = b1_extract {
        let mut itt1_by_father: BTreeMap<&str, Vec<&Itt1Row>> = BTreeMap::new();
        for row in &b1.itt1 {
            itt1_by_father
                .entry(row.father.trim())
                .or_default()
                .push(row);
        }
        for hdr in &b1.oitt {
            let raw_parent = hdr.code.trim();
            if raw_parent.is_empty() {
                continue;
            }
            let canonical_parent = b1_code_to_part
                .get(raw_parent)
                .cloned()
                .unwrap_or_else(|| raw_parent.to_string());
            if options.skip_blocked_entities
                && (blocked_keys.contains(&canonical_sku_key(&canonical_parent))
                    || blocked_keys.contains(&canonical_sku_key(raw_parent)))
            {
                skipped_records.push(LtmcSkippedRecord {
                    entity_kind: "bom".into(),
                    record_id: format!("B1-BOM-{raw_parent}"),
                    reason: "quarantined by shadow-diff pre-check error".into(),
                });
                continue;
            }
            let bom_id = format!("B1-BOM-{canonical_parent}");
            if boms_by_id
                .values()
                .any(|b| b.parent_item_id.as_str() == canonical_parent && b.plant_id == plant_id)
            {
                continue;
            }
            let lines: Vec<LtmcBomLineRecord> = itt1_by_father
                .get(raw_parent)
                .map(|rows| {
                    rows.iter()
                        .enumerate()
                        .map(|(idx, r)| {
                            let comp = b1_code_to_part
                                .get(r.code.trim())
                                .cloned()
                                .unwrap_or_else(|| r.code.trim().to_string());
                            LtmcBomLineRecord {
                                component_item_id: PartId::new(comp),
                                qty_per: r.quantity,
                                unit: Unit::Ea,
                                component_scrap_pct: Decimal::ZERO,
                                is_phantom: r.is_phantom(),
                                operation_seq: Some(((idx + 1) * 10) as u32),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            boms_by_id.insert(
                bom_id.clone(),
                LtmcBomRecord {
                    id: bom_id,
                    company: company_code.clone(),
                    plant_id: plant_id.clone(),
                    parent_item_id: PartId::new(&canonical_parent),
                    revision: Revision::new("A"),
                    alt_bom: "01".to_string(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: if hdr.quantity > Decimal::ZERO {
                        hdr.quantity
                    } else {
                        Decimal::ONE
                    },
                    lines,
                },
            );
        }
    }

    // Mark parent items of BOMs as Manufactured if currently generic Purchased (unless Phantom)
    for bom in boms_by_id.values() {
        if let Some(item) = items_by_id.get_mut(bom.parent_item_id.as_str())
            && item.kind == LtmcItemKind::Purchased
        {
            item.kind = LtmcItemKind::Manufactured;
        }
    }

    // ---- 8. Stage Routings (S/4 PLKO + PLPO) ----
    let mut routings_by_id: BTreeMap<String, LtmcRoutingRecord> = BTreeMap::new();
    let mut plko_by_plnnr: BTreeMap<&str, &PlkoRow> = BTreeMap::new();
    if let Some(ref s4) = s4_extract {
        for hdr in &s4.plko {
            plko_by_plnnr.insert(hdr.plnnr.trim(), hdr);
        }
    }
    let mut plpo_by_plnnr: BTreeMap<String, Vec<&PlpoLtmcRow>> = BTreeMap::new();
    for op in &plpo_ltmc_rows {
        let plnnr = op.plnnr.trim();
        if !plnnr.is_empty() {
            plpo_by_plnnr
                .entry(plnnr.to_string())
                .or_default()
                .push(op);
        }
        // Synthesize WorkCenter record if PLPO references an ARBPL absent from CRHD
        let arbpl = op.arbpl.trim();
        if !arbpl.is_empty() && !wcs_by_id.contains_key(arbpl) {
            let op_plant = non_empty(&op.werks)
                .map(PlantId::new)
                .unwrap_or_else(|| plant_id.clone());
            wcs_by_id.insert(
                arbpl.to_string(),
                LtmcWorkCenterRecord {
                    id: arbpl.to_string(),
                    company: company_code.clone(),
                    plant_id: op_plant,
                    code: arbpl.to_string(),
                    name: format!("SAP Work Center {arbpl}"),
                    daily_capacity_minutes: 480,
                    shifts_per_day: 1,
                    labor_rate_per_hr: default_labor_rate(),
                    machine_overhead_rate_per_hr: default_machine_rate(),
                    alternate_wc_id: None,
                },
            );
        }
    }

    for (plnnr, mut op_rows) in plpo_by_plnnr {
        op_rows.sort_by(|a, b| a.vornr.cmp(&b.vornr));
        let hdr = plko_by_plnnr.get(plnnr.as_str()).copied();
        let matnr = hdr
            .and_then(|h| non_empty(&h.matnr))
            .or_else(|| op_rows.iter().find_map(|o| non_empty(&o.matnr)))
            .unwrap_or_else(|| plnnr.clone());
        let r_plant = hdr
            .and_then(|h| non_empty(&h.werks))
            .or_else(|| op_rows.iter().find_map(|o| non_empty(&o.werks)))
            .map(PlantId::new)
            .unwrap_or_else(|| plant_id.clone());

        if options.skip_blocked_entities
            && (blocked_keys.contains(&canonical_sku_key(&matnr))
                || blocked_keys.contains(&canonical_sku_key(&plnnr)))
        {
            skipped_records.push(LtmcSkippedRecord {
                entity_kind: "routing".into(),
                record_id: plnnr,
                reason: "quarantined by shadow-diff pre-check error".into(),
            });
            continue;
        }

        let ops: Vec<LtmcRoutingOpRecord> = op_rows
            .iter()
            .enumerate()
            .map(|(idx, op)| {
                let op_seq = op
                    .vornr
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n > 0)
                    .unwrap_or(((idx + 1) * 10) as u32);
                let name = if op.ltxa1.trim().is_empty() {
                    format!("Op {op_seq} ({})", op.arbpl.trim())
                } else {
                    op.ltxa1.trim().to_string()
                };
                LtmcRoutingOpRecord {
                    op_seq,
                    name,
                    work_center_id: op.arbpl.trim().to_string(),
                    setup_minutes: sap_time_to_minutes(op.vgw01, &op.vge01),
                    run_minutes_per_unit: sap_time_to_minutes(op.vgw02, &op.vge02),
                    is_outside_process: is_truthy_sap_flag(&op.subcon)
                        || !op.lifnr.trim().is_empty(),
                    subcontract_vendor_id: non_empty(&op.lifnr).map(VendorId::new),
                    outside_min_lot_charge: op.outside_min_lot,
                    outside_per_unit_charge: op.outside_per_unit,
                }
            })
            .collect();

        routings_by_id.insert(
            plnnr.clone(),
            LtmcRoutingRecord {
                id: plnnr,
                company: company_code.clone(),
                plant_id: r_plant,
                item_id: PartId::new(matnr),
                revision: Revision::new("A"),
                ops,
            },
        );
    }

    bundle.vendors = vendors_by_id.into_values().collect();
    bundle.work_centers = wcs_by_id.into_values().collect();
    bundle.items = items_by_id.into_values().collect();
    bundle.boms = boms_by_id.into_values().collect();
    bundle.routings = routings_by_id.into_values().collect();

    let blocked = (!blocking_errors.is_empty() && !options.skip_blocked_entities)
        || (!warnings.is_empty() && !options.allow_warnings);

    let staged_counts = bundle.counts();
    let report = LtmcCutoverReport {
        company: company_code,
        plant: plant_id,
        dry_run: options.dry_run,
        cutover_executed: false,
        blocked,
        s4_tables_loaded,
        b1_tables_loaded,
        precheck_summary: audit.summary,
        blocking_errors,
        warnings,
        staged_counts,
        imported_counts: LtmcEntityCounts::default(),
        updated_counts: LtmcEntityCounts::default(),
        skipped_records,
    };

    Ok((bundle, report))
}

/// Runs SAP `LTMC` staging, enforces the shadow-diff pre-check gate, and writes all clean records
/// into `sink` (updating `imported_counts` and `updated_counts` on the returned [`LtmcCutoverReport`]).
pub fn execute_sap_ltmc_cutover(
    s4_dir: Option<&Path>,
    b1_dir: Option<&Path>,
    company: &str,
    plant: &str,
    options: &LtmcCutoverOptions,
    sink: &mut dyn LtmcMasterSink,
) -> ErpResult<LtmcCutoverReport> {
    let (bundle, mut report) =
        stage_sap_ltmc_cutover(s4_dir, b1_dir, company, plant, options)?;

    if report.blocked || options.dry_run {
        return Ok(report);
    }

    for v in &bundle.vendors {
        match sink.upsert_vendor(v)? {
            LtmcWriteOutcome::Created => report.imported_counts.vendors += 1,
            LtmcWriteOutcome::Updated => report.updated_counts.vendors += 1,
        }
    }
    for wc in &bundle.work_centers {
        match sink.upsert_work_center(wc)? {
            LtmcWriteOutcome::Created => report.imported_counts.work_centers += 1,
            LtmcWriteOutcome::Updated => report.updated_counts.work_centers += 1,
        }
    }
    for item in &bundle.items {
        match sink.upsert_item(item)? {
            LtmcWriteOutcome::Created => report.imported_counts.items += 1,
            LtmcWriteOutcome::Updated => report.updated_counts.items += 1,
        }
    }
    for bom in &bundle.boms {
        match sink.upsert_bom(bom)? {
            LtmcWriteOutcome::Created => report.imported_counts.boms += 1,
            LtmcWriteOutcome::Updated => report.updated_counts.boms += 1,
        }
    }
    for routing in &bundle.routings {
        match sink.upsert_routing(routing)? {
            LtmcWriteOutcome::Created => report.imported_counts.routings += 1,
            LtmcWriteOutcome::Updated => report.updated_counts.routings += 1,
        }
    }

    report.cutover_executed = true;
    Ok(report)
}

// ============================================================================
// Internal Table-File Loader & SAP Parameter Mappers
// ============================================================================

fn load_table_file<T: serde::de::DeserializeOwned>(
    dir: &Path,
    table: &str,
) -> ErpResult<Option<(String, Vec<T>)>> {
    let lower = table.to_ascii_lowercase();
    let upper = table.to_ascii_uppercase();
    let candidates = [
        (format!("{upper}.csv"), false),
        (format!("{lower}.csv"), false),
        (format!("{upper}.json"), true),
        (format!("{lower}.json"), true),
    ];
    for (file_name, is_json) in candidates {
        let path = dir.join(&file_name);
        if path.is_file() {
            let raw = fs::read_to_string(&path)?;
            let rows = if is_json {
                parse_json_rows::<T>(&raw)
            } else {
                parse_csv_rows::<T>(&raw)
            }
            .map_err(|e| {
                ErpError::Validation(format!(
                    "failed to parse SAP table '{file_name}' in '{}': {e}",
                    dir.display()
                ))
            })?;
            return Ok(Some((upper, rows)));
        }
    }
    Ok(None)
}

fn build_plant_mrp_settings(row: &MarcMrpRow) -> LtmcPlantMrpSettings {
    let mrp_type = match row.dismm.trim().to_ascii_uppercase().as_str() {
        "VB" | "VM" | "V1" | "V2" => LtmcMrpType::VB,
        "ND" => LtmcMrpType::ND,
        _ => LtmcMrpType::PD,
    };
    let planning_strategy = match row.strgr.trim() {
        "20" | "25" | "50" => LtmcPlanningStrategy::MakeToOrder20,
        "40" => LtmcPlanningStrategy::PlanningWithFinalAssembly40,
        _ => LtmcPlanningStrategy::MakeToStock10,
    };
    let lot_sizing = match row.disls.trim().to_ascii_uppercase().as_str() {
        "FX" => LtmcLotSizing::FX,
        "HB" => LtmcLotSizing::HB,
        "MB" => LtmcLotSizing::MB,
        "WB" => LtmcLotSizing::WB,
        "PK" => LtmcLotSizing::PK,
        _ => LtmcLotSizing::EX,
    };
    let special_procurement = match row.sobsl.trim() {
        "30" => LtmcSpecialProcurement::Subcontract30,
        "40" => LtmcSpecialProcurement::StoTransfer40,
        "50" => LtmcSpecialProcurement::Phantom50,
        _ => LtmcSpecialProcurement::None,
    };
    LtmcPlantMrpSettings {
        mrp_type,
        mrp_controller: row.dispo.trim().to_string(),
        planning_strategy,
        lot_sizing,
        fixed_lot_size: row.bstfe.filter(|d| *d > Decimal::ZERO),
        min_lot_size: row.bstmi.filter(|d| *d > Decimal::ZERO),
        max_lot_size: row.bstma.filter(|d| *d > Decimal::ZERO),
        rounding_value: row.bstrf.filter(|d| *d > Decimal::ZERO),
        safety_stock: row.eisbe.max(Decimal::ZERO),
        safety_time_days: row.shzet,
        gr_processing_days: row.webaz,
        planning_time_fence_days: row.fxhor,
        lead_time_days: row.plifz,
        assembly_scrap_pct: row.ausss.max(Decimal::ZERO),
        special_procurement,
        source_plant: non_empty(&row.source_plant).map(PlantId::new),
        discontinuation_date: row.ausdt,
        followup_item_id: non_empty(&row.nfmat).map(PartId::new),
        preferred_vendor_id: None,
        pir_price_breaks: Vec::new(),
    }
}

fn map_mtart_to_item_kind(mtart: &str, is_phantom: bool) -> LtmcItemKind {
    if is_phantom {
        return LtmcItemKind::Phantom;
    }
    match mtart.trim().to_ascii_uppercase().as_str() {
        "FERT" | "HALB" | "KMAT" => LtmcItemKind::Manufactured,
        "DIEN" => LtmcItemKind::Service,
        "NLAG" | "UNBW" => LtmcItemKind::NonInventory,
        "RAW_BAR" | "BAR" => LtmcItemKind::RawBarStock,
        _ => LtmcItemKind::Purchased,
    }
}

fn sap_time_to_minutes(val: Decimal, unit: &str) -> Decimal {
    match unit.trim().to_ascii_uppercase().as_str() {
        "H" | "HR" | "HRS" | "STD" | "HUR" => (val * Decimal::from(60)).round_dp(4),
        "S" | "SEC" => (val / Decimal::from(60)).round_dp(4),
        _ => val.round_dp(4),
    }
}

fn parse_payment_terms_days(zterm: &str) -> u16 {
    let digits: String = zterm.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        30
    } else {
        digits.parse::<u16>().unwrap_or(30)
    }
}

fn parse_currency_or(raw: &str, fallback: Currency) -> Currency {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    Currency::new(trimmed).unwrap_or(fallback)
}

fn non_empty(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_truthy_sap_flag(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_uppercase().as_str(),
        "X" | "1" | "TRUE" | "YES"
    )
}

fn build_address(
    street: &str,
    city: &str,
    state: &str,
    postal_code: &str,
    country_iso2: &str,
) -> Option<LtmcPostalAddress> {
    if [street, city, state, postal_code, country_iso2]
        .iter()
        .all(|s| s.trim().is_empty())
    {
        return None;
    }
    Some(LtmcPostalAddress {
        street: street.trim().to_string(),
        city: city.trim().to_string(),
        state: state.trim().to_string(),
        postal_code: postal_code.trim().to_string(),
        country_iso2: country_iso2.trim().to_ascii_uppercase(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[derive(Default)]
    struct MemorySink {
        vendors: BTreeMap<String, LtmcVendorRecord>,
        work_centers: BTreeMap<String, LtmcWorkCenterRecord>,
        items: BTreeMap<String, LtmcItemRecord>,
        boms: BTreeMap<String, LtmcBomRecord>,
        routings: BTreeMap<String, LtmcRoutingRecord>,
    }

    impl LtmcMasterSink for MemorySink {
        fn upsert_vendor(&mut self, record: &LtmcVendorRecord) -> ErpResult<LtmcWriteOutcome> {
            let existed = self
                .vendors
                .insert(record.id.as_str().to_string(), record.clone())
                .is_some();
            Ok(if existed {
                LtmcWriteOutcome::Updated
            } else {
                LtmcWriteOutcome::Created
            })
        }
        fn upsert_work_center(
            &mut self,
            record: &LtmcWorkCenterRecord,
        ) -> ErpResult<LtmcWriteOutcome> {
            let existed = self
                .work_centers
                .insert(record.id.clone(), record.clone())
                .is_some();
            Ok(if existed {
                LtmcWriteOutcome::Updated
            } else {
                LtmcWriteOutcome::Created
            })
        }
        fn upsert_item(&mut self, record: &LtmcItemRecord) -> ErpResult<LtmcWriteOutcome> {
            let existed = self
                .items
                .insert(record.id.as_str().to_string(), record.clone())
                .is_some();
            Ok(if existed {
                LtmcWriteOutcome::Updated
            } else {
                LtmcWriteOutcome::Created
            })
        }
        fn upsert_bom(&mut self, record: &LtmcBomRecord) -> ErpResult<LtmcWriteOutcome> {
            let existed = self
                .boms
                .insert(record.id.clone(), record.clone())
                .is_some();
            Ok(if existed {
                LtmcWriteOutcome::Updated
            } else {
                LtmcWriteOutcome::Created
            })
        }
        fn upsert_routing(&mut self, record: &LtmcRoutingRecord) -> ErpResult<LtmcWriteOutcome> {
            let existed = self
                .routings
                .insert(record.id.clone(), record.clone())
                .is_some();
            Ok(if existed {
                LtmcWriteOutcome::Updated
            } else {
                LtmcWriteOutcome::Created
            })
        }
    }

    #[test]
    fn ltmc_blocks_dirty_bom_cycle_and_imports_clean_s4_plus_b1_with_full_mrp_params() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let s4_dir = tmp.path().join("s4");
        let b1_dir = tmp.path().join("b1");
        fs::create_dir_all(&s4_dir).unwrap();
        fs::create_dir_all(&b1_dir).unwrap();

        fs::write(
            s4_dir.join("MARA.csv"),
            "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\n\
             VT-MCR-600,FERT,EA,VoltTrack 600mm Reel,45.0,KG\n\
             VT-DRUM-600,ROH,EA,600mm Steel Drum,18.5,KG\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("MARC.csv"),
            "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,BSTFE,BSTMI,BSTMA,BSTRF,PLIFZ,EISBE,SHZET,WEBAZ,FXHOR,AUSSS,BESKZ,SOBSL,AUSDT,NFMAT\n\
             VT-MCR-600,US-01,PD,M01,40,EX,,1,50,1,12,5,2,1,14,1.5,E,,,\n\
             VT-DRUM-600,US-01,VB,B02,10,FX,25,10,100,5,14,20,3,2,7,2.0,F,,2027-12-31,VT-DRUM-600-V2\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("STKO.csv"),
            "STLNR,MATNR,WERKS,STLAN,STLAL,BMENG,BMEIN,DATUV,DATUB\n\
             BOM-100,VT-MCR-600,US-01,1,01,1,EA,2026-01-01,2030-12-31\n",
        )
        .unwrap();
        // Start with a BOM cycle (VT-MCR-600 -> VT-MCR-600) to prove pre-check blocks cutover!
        fs::write(
            s4_dir.join("STPO.csv"),
            "STLNR,MATNR,IDNRK,MENGE,MEINS,DUMPS,DATUV,DATUB,POSNR,WERKS\n\
             BOM-100,VT-MCR-600,VT-MCR-600,1,EA,,2026-01-01,2030-12-31,0010,US-01\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("CRHD.csv"),
            "ARBPL,WERKS,KTEXT,VERWE,DAILY_CAP_MIN,SHIFTS,LABOR_RATE,MACHINE_RATE,ALT_ARBPL\n\
             WC-CNC-01,US-01,5-Axis Boring Mill,0001,960,2,95.00,125.00,WC-CNC-02\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("PLKO.csv"),
            "PLNNR,PLNAL,MATNR,WERKS,KTEXT\n\
             RTG-600,01,VT-MCR-600,US-01,600mm Reel Assembly\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("PLPO.csv"),
            "PLNNR,VORNR,ARBPL,VGW01,VGW02,VGE01,VGE02,LTXA1\n\
             RTG-600,0010,WC-CNC-01,1.5,30,H,MIN,Bore Hub & Flange\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("LFA1.csv"),
            "LIFNR,NAME1,LAND1,ORT01,REGIO,PSTLZ,STRAS,STCD1,STCEG,WAERS,ZTERM,SMTP_ADDR,TELF1,VBUND,SUBCON\n\
             VEND-SEW,SEW-Eurodrive USA,US,Lyman,SC,29365,1295 Old Spartanburg Hwy,57-1234567,,USD,NT45,orders@sew.example,864-555-0100,,\n",
        )
        .unwrap();
        fs::write(
            s4_dir.join("EINA.csv"),
            "INFNR,MATNR,LIFNR,WERKS,MEINS,NETPR,PEINH,WAERS,MINBM,APLFZ\n\
             5300001,VT-DRUM-600,VEND-SEW,US-01,EA,540.00,1,USD,10,14\n\
             5300002,VT-DRUM-600,VEND-SEW,US-01,EA,495.00,1,USD,50,12\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("OITM.csv"),
            "ItemCode,ItemName,InvntryUom,BuyUnitMsr,AvgPrice,OnHand,U_CorpMatnr\n\
             MX-DRUM-600,Tambor 600mm,EA,EA,525.00,4,VT-DRUM-600\n\
             MX-BRKT-LOCAL,Local Bracket MX,EA,EA,32.50,15,\n",
        )
        .unwrap();
        fs::write(
            b1_dir.join("OCRD.csv"),
            "CardCode,CardName,CardType,LicTradNum,Currency,U_IntercompanyCode\n\
             VEND-MX-STEEL,Aceros Monterrey SA,S,AMS980101ABC,MXN,\n\
             CUST-MX-01,Cliente Local,C,CLO990101XYZ,MXN,\n",
        )
        .unwrap();

        let opts = LtmcCutoverOptions::default();
        let mut sink = MemorySink::default();

        // 1. Dirty BOM cycle MUST block cutover with 0 records imported!
        let blocked_report = execute_sap_ltmc_cutover(
            Some(&s4_dir),
            Some(&b1_dir),
            "US01",
            "US-01",
            &opts,
            &mut sink,
        )
        .expect("precheck report");
        assert!(blocked_report.blocked);
        assert!(!blocked_report.cutover_executed);
        assert!(!blocked_report.blocking_errors.is_empty());
        assert_eq!(blocked_report.imported_counts.total(), 0);
        assert!(sink.items.is_empty());

        // 2. Fix BOM cycle (VT-MCR-600 -> VT-DRUM-600) and run real cutover!
        fs::write(
            s4_dir.join("STPO.csv"),
            "STLNR,MATNR,IDNRK,MENGE,MEINS,DUMPS,DATUV,DATUB,POSNR,WERKS\n\
             BOM-100,VT-MCR-600,VT-DRUM-600,1,EA,,2026-01-01,2030-12-31,0010,US-01\n",
        )
        .unwrap();

        let clean_report = execute_sap_ltmc_cutover(
            Some(&s4_dir),
            Some(&b1_dir),
            "US01",
            "US-01",
            &opts,
            &mut sink,
        )
        .expect("clean cutover");
        assert!(!clean_report.blocked);
        assert!(clean_report.cutover_executed);
        assert!(clean_report.blocking_errors.is_empty());
        assert_eq!(clean_report.imported_counts.vendors, 2); // LFA1 + OCRD supplier (Customer excluded)
        assert_eq!(clean_report.imported_counts.work_centers, 1);
        assert_eq!(clean_report.imported_counts.items, 3); // 2 MARA + 1 B1-local OITM (MX-DRUM merged via U_CorpMatnr)
        assert_eq!(clean_report.imported_counts.boms, 1);
        assert_eq!(clean_report.imported_counts.routings, 1);

        // Verify full MRP 1-4 parameters + EINA PIR price breaks!
        let drum = sink.items.get("VT-DRUM-600").expect("drum");
        let mrp = drum.plant_mrp.get("US-01").expect("US-01 mrp");
        assert_eq!(mrp.mrp_type, LtmcMrpType::VB);
        assert_eq!(mrp.mrp_controller, "B02");
        assert_eq!(mrp.lot_sizing, LtmcLotSizing::FX);
        assert_eq!(mrp.fixed_lot_size, Some(Decimal::from(25)));
        assert_eq!(mrp.min_lot_size, Some(Decimal::from(10)));
        assert_eq!(mrp.max_lot_size, Some(Decimal::from(100)));
        assert_eq!(mrp.rounding_value, Some(Decimal::from(5)));
        assert_eq!(mrp.safety_time_days, 3);
        assert_eq!(mrp.gr_processing_days, 2);
        assert_eq!(mrp.planning_time_fence_days, 7);
        assert_eq!(mrp.assembly_scrap_pct, Decimal::from_str("2.0").unwrap());
        assert_eq!(mrp.followup_item_id, Some(PartId::new("VT-DRUM-600-V2")));
        assert_eq!(mrp.preferred_vendor_id, Some(VendorId::new("VEND-SEW")));
        assert_eq!(mrp.pir_price_breaks.len(), 2);
        assert_eq!(mrp.pir_price_breaks[0].min_qty, Decimal::from(10));
        assert_eq!(mrp.pir_price_breaks[1].min_qty, Decimal::from(50));

        // Verify setup time converted from 1.5 H -> 90 MIN
        let rtg = sink.routings.get("RTG-600").expect("routing");
        assert_eq!(rtg.ops[0].setup_minutes, Decimal::from(90));
        assert_eq!(rtg.ops[0].run_minutes_per_unit, Decimal::from(30));

        // Re-running is 100% idempotent (updates existing rather than failing on duplicates)
        let rerun = execute_sap_ltmc_cutover(
            Some(&s4_dir),
            Some(&b1_dir),
            "US01",
            "US-01",
            &opts,
            &mut sink,
        )
        .expect("idempotent rerun");
        assert_eq!(rerun.imported_counts.total(), 0);
        assert_eq!(rerun.updated_counts.total(), 8);
    }
}

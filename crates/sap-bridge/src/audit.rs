//! Automated Shadow-Diff Anomaly Detector across SAP R/3, S/4HANA, SAP B1, and 3D CAD scenes.
//!
//! Detects all 6 enterprise manufacturing ERP failure modes deterministically:
//! 1. **Dirty Master Data** (`DirtyMasterData`): duplicate `MATNR`/`ItemCode`, cross-system SKU
//!    collisions, orphan `U_CorpMatnr` cross-refs, invalid/missing UoMs, and `MARA` ↔ `OITM` /
//!    `STPO` UoM dimension mismatches.
//! 2. **Drifted & Broken BOMs** (`DriftedOrBrokenBom`): BOM cycles in `STPO`/`ITT1`, missing
//!    child/parent parts, broken phantom assemblies (`SOBSL=50`, `DUMPS=X`, `IssueMthd=P`), and
//!    cross-entity BOM version drift between core S/4 (`US-01`/`DE-01`) and regional B1 (`MX-01`).
//! 3. **CAD ↔ ERP Drift** (`CadErpDrift`): 3D solids present in `bomcad_scene::Scene` absent from
//!    the ERP BOM, ERP BOM parts missing from the 3D scene, and instance-count mismatches.
//! 4. **B1 ↔ S/4 Intercompany Re-Keying Breaks** (`IntercompanyRekeyBreak`): missing counterparty
//!    orders, missing/extra line items, quantity mismatches, transfer price mismatches, currency
//!    mismatches, and date drift between B1 `OPOR`/`POR1` and S/4 `VBAK`/`VBAP`.
//! 5. **GR/IR & Inventory-to-GL Breaks** (`GrIrAndInventoryGlBreak`): unbalanced `ACDOCA`/`OJDT`
//!    documents, `MB51`/`OIGN`/`OIGE` cumulative movement vs `MARD`/`OITW` balance breaks,
//!    subledger valuation vs `ACDOCA`/`OJDT` inventory account breaks, and `2110` GR/IR breaks.
//! 6. **Blind Regional B1 ATP Gaps** (`BlindRegionalAtpGap`): open B1 `ORDR` stockouts where core
//!    S/4 `MARD` holds transferable unrestricted stock, with an exact [`RescueTransferPlan`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, CompanyCode, Currency, Dimension, FxTable, Money, PartId, PlantId, Qty,
    StorageLocation, Unit, accounts,
};
use bomcad_scene::{Scene, body_name};

use crate::b1::B1Extract;
use crate::s4::{S4Extract, normalize_company_code};

/// Severity classification for a detected shadow-diff anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalySeverity {
    Critical,
    Error,
    Warning,
}

/// The 6 enterprise SAP / CAD shadow-diff failure modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyCategory {
    DirtyMasterData,
    DriftedOrBrokenBom,
    CadErpDrift,
    IntercompanyRekeyBreak,
    GrIrAndInventoryGlBreak,
    BlindRegionalAtpGap,
}

/// One stock-transport rescue transfer leg from a core S/4 plant to a stocked-out regional B1 plant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RescueTransferLeg {
    pub from_company: CompanyCode,
    pub from_plant: PlantId,
    pub from_storage_location: StorageLocation,
    pub to_company: CompanyCode,
    pub to_plant: PlantId,
    pub to_warehouse: StorageLocation,
    pub canonical_part_id: PartId,
    pub b1_item_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub transfer_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub donor_unrestricted_before: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub donor_safety_stock: Decimal,
    pub estimated_lead_days: u32,
}

/// Exact intercompany STO rescue transfer plan resolving a blind regional B1 customer stockout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RescueTransferPlan {
    pub b1_entity: CompanyCode,
    pub b1_plant: PlantId,
    pub b1_doc_num: String,
    pub customer_code: String,
    pub canonical_part_id: PartId,
    pub b1_item_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub demanded_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub local_available_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shortfall_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub rescued_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_gap_qty: Decimal,
    pub unit: Unit,
    pub legs: Vec<RescueTransferLeg>,
}

/// Structured anomaly emitted by the shadow-diff detector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowAnomaly {
    pub code: String,
    pub severity: AnomalySeverity,
    pub category: AnomalyCategory,
    pub entities: Vec<CompanyCode>,
    pub record_id: String,
    pub description: String,
    pub remediation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rescue_plan: Option<RescueTransferPlan>,
}

/// Aggregate counts produced alongside every shadow audit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditSummary {
    pub total_anomalies: usize,
    pub critical_count: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub by_category: BTreeMap<AnomalyCategory, usize>,
    pub rescue_plan_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_rescued_qty: Decimal,
}

impl AuditSummary {
    pub fn from_findings(anomalies: &[ShadowAnomaly], rescue_plans: &[RescueTransferPlan]) -> Self {
        let mut s = Self {
            total_anomalies: anomalies.len(),
            rescue_plan_count: rescue_plans.len(),
            total_rescued_qty: rescue_plans
                .iter()
                .fold(Decimal::ZERO, |acc, p| acc.saturating_add(p.rescued_qty)),
            ..Self::default()
        };
        for a in anomalies {
            match a.severity {
                AnomalySeverity::Critical => s.critical_count += 1,
                AnomalySeverity::Error => s.error_count += 1,
                AnomalySeverity::Warning => s.warning_count += 1,
            }
            *s.by_category.entry(a.category).or_insert(0) += 1;
        }
        s
    }
}

/// Tunable audit tolerances and account classification rules.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditConfig {
    /// Numeric quantity comparison tolerance (default `0.0001`).
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_tolerance: Decimal,
    /// Monetary valuation comparison tolerance in functional currency (default `0.05`).
    #[serde(with = "rust_decimal::serde::str")]
    pub valuation_tolerance: Decimal,
    /// Unit transfer price comparison tolerance (default `0.01`).
    #[serde(with = "rust_decimal::serde::str")]
    pub price_tolerance: Decimal,
    /// Allowed calendar-day difference between paired intercompany PO and SO dates (default `7`).
    pub date_tolerance_days: i64,
    /// Canonical GL inventory account codes (`1300`..`1390`).
    pub inventory_accounts: BTreeSet<AccountCode>,
    /// Canonical GL GR/IR clearing account codes (`2110`).
    pub gr_ir_accounts: BTreeSet<AccountCode>,
    /// Optional explicit mapping from CAD solid body name -> canonical `PartId`.
    #[serde(default)]
    pub cad_part_map: BTreeMap<String, PartId>,
    /// Optional non-geometric ERP parts (e.g. lubricant, firmware, paint) excluded from CAD geometry checks.
    #[serde(default)]
    pub cad_ignored_parts: BTreeSet<PartId>,
    /// When `true`, rescue transfer plans preserve each S/4 donor plant's `MARC.EISBE` safety stock first.
    pub protect_donor_safety_stock: bool,
}

impl Default for AuditConfig {
    fn default() -> Self {
        let inventory_accounts = [
            accounts::INVENTORY_RAW,
            accounts::INVENTORY_WIP,
            accounts::INVENTORY_FG,
            accounts::INVENTORY_Q_STOCK,
            accounts::INVENTORY_QUARANTINE,
            accounts::INTERCOMPANY_IN_TRANSIT,
        ]
        .into_iter()
        .map(AccountCode::from)
        .collect();
        let gr_ir_accounts = [accounts::GR_IR_CLEARING]
            .into_iter()
            .map(AccountCode::from)
            .collect();
        Self {
            qty_tolerance: Decimal::new(1, 4),
            valuation_tolerance: Decimal::new(5, 2),
            price_tolerance: Decimal::new(1, 2),
            date_tolerance_days: 7,
            inventory_accounts,
            gr_ir_accounts,
            cad_part_map: BTreeMap::new(),
            cad_ignored_parts: BTreeSet::new(),
            protect_donor_safety_stock: true,
        }
    }
}

/// A 3D CAD [`bomcad_scene::Scene`] attached to a corporate assembly/plant for CAD ↔ ERP drift auditing.
#[derive(Debug, Clone)]
pub struct CadSceneAttachment {
    /// Root assembly `PartId` whose ERP BOM this 3D scene represents (`None` = compare against all leaf BOM parts).
    pub assembly_part_id: Option<PartId>,
    /// Optional ERP plant whose BOM should be compared against this scene.
    pub plant: Option<PlantId>,
    pub scene: Scene,
}

impl CadSceneAttachment {
    pub fn new(
        assembly_part_id: Option<PartId>,
        plant: Option<PlantId>,
        scene: Scene,
    ) -> Self {
        Self {
            assembly_part_id,
            plant,
            scene,
        }
    }
}

/// Complete multi-entity SAP + CAD snapshot fed into [`crate::federate_and_audit`].
#[derive(Debug, Clone)]
pub struct SapLandscapeSnapshot {
    pub snapshot_id: String,
    pub as_of_date: NaiveDate,
    pub s4_extracts: Vec<S4Extract>,
    pub b1_extracts: Vec<B1Extract>,
    pub cad_scenes: Vec<CadSceneAttachment>,
    pub fx_table: FxTable,
    pub config: AuditConfig,
}

impl SapLandscapeSnapshot {
    pub fn new(snapshot_id: impl Into<String>, as_of_date: NaiveDate) -> Self {
        Self {
            snapshot_id: snapshot_id.into(),
            as_of_date,
            s4_extracts: Vec::new(),
            b1_extracts: Vec::new(),
            cad_scenes: Vec::new(),
            fx_table: FxTable::new(),
            config: AuditConfig::default(),
        }
    }

    pub fn with_s4(mut self, extract: S4Extract) -> Self {
        self.s4_extracts.push(extract);
        self
    }

    pub fn with_b1(mut self, extract: B1Extract) -> Self {
        self.b1_extracts.push(extract);
        self
    }

    pub fn with_cad_scene(
        mut self,
        assembly_part_id: Option<PartId>,
        plant: Option<PlantId>,
        scene: Scene,
    ) -> Self {
        self.cad_scenes
            .push(CadSceneAttachment::new(assembly_part_id, plant, scene));
        self
    }

    pub fn with_fx_table(mut self, fx_table: FxTable) -> Self {
        self.fx_table = fx_table;
        self
    }

    pub fn with_config(mut self, config: AuditConfig) -> Self {
        self.config = config;
        self
    }
}

/// Raw result returned by [`run_shadow_audit`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowAuditResult {
    pub anomalies: Vec<ShadowAnomaly>,
    pub rescue_plans: Vec<RescueTransferPlan>,
    pub summary: AuditSummary,
}

/// Normalizes a SKU key for collision detection (uppercase, `_`/space → `-`, numeric leading zeros stripped).
pub fn canonical_sku_key(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_uppercase();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let stripped = trimmed.trim_start_matches('0');
        return if stripped.is_empty() {
            "0".to_string()
        } else {
            stripped.to_string()
        };
    }
    trimmed
        .chars()
        .map(|c| if c == '_' || c == ' ' { '-' } else { c })
        .collect()
}

/// Executes all 6 shadow-diff anomaly detectors deterministically over `snapshot`.
pub fn run_shadow_audit(snapshot: &SapLandscapeSnapshot) -> ShadowAuditResult {
    let mut anomalies = Vec::new();
    let mut rescue_plans = Vec::new();

    audit_dirty_master_data(snapshot, &mut anomalies);
    audit_drifted_and_broken_boms(snapshot, &mut anomalies);
    audit_cad_erp_drift(snapshot, &mut anomalies);
    audit_intercompany_rekey_breaks(snapshot, &mut anomalies);
    audit_grir_and_inventory_gl_breaks(snapshot, &mut anomalies);
    audit_blind_regional_atp_gaps(snapshot, &mut anomalies, &mut rescue_plans);

    let summary = AuditSummary::from_findings(&anomalies, &rescue_plans);
    ShadowAuditResult {
        anomalies,
        rescue_plans,
        summary,
    }
}

// ============================================================================
// Shared Index Helpers
// ============================================================================

fn all_s4_companies(snapshot: &SapLandscapeSnapshot) -> Vec<CompanyCode> {
    let mut set = BTreeSet::new();
    for s4 in &snapshot.s4_extracts {
        for co in s4.companies.keys() {
            set.insert(co.clone());
        }
        for co in s4.plant_to_company.values() {
            set.insert(co.clone());
        }
    }
    set.into_iter().collect()
}

fn build_mara_index(snapshot: &SapLandscapeSnapshot) -> BTreeMap<String, &crate::s4::MaraRow> {
    let mut map = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for row in &s4.mara {
            let key = row.matnr.trim().to_string();
            map.entry(key).or_insert(row);
        }
    }
    map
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

fn convert_amount_to_currency(
    amount: Decimal,
    from: Currency,
    to: Currency,
    on: NaiveDate,
    fx: &FxTable,
) -> Option<Decimal> {
    if from == to {
        return Some(amount);
    }
    fx.convert(Money::new(amount, from), to, on)
        .ok()
        .map(|m| m.amount)
}

// ============================================================================
// Detector 1: Dirty Master Data
// ============================================================================

fn audit_dirty_master_data(snapshot: &SapLandscapeSnapshot, anomalies: &mut Vec<ShadowAnomaly>) {
    let s4_entities = all_s4_companies(snapshot);

    // 1a. Duplicate MATNR & normalized SKU collisions inside S/4 MARA + invalid UoMs
    let mut mara_exact_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut mara_by_norm: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut mara_units: BTreeMap<String, Unit> = BTreeMap::new();
    let mut mara_raw_set: BTreeSet<String> = BTreeSet::new();

    for s4 in &snapshot.s4_extracts {
        for row in &s4.mara {
            let matnr = row.matnr.trim().to_string();
            mara_raw_set.insert(matnr.clone());
            *mara_exact_counts.entry(matnr.clone()).or_insert(0) += 1;
            mara_by_norm
                .entry(canonical_sku_key(&matnr))
                .or_default()
                .insert(matnr.clone());

            match Unit::parse(&row.meins) {
                Ok(u) => {
                    mara_units.entry(matnr.clone()).or_insert(u);
                }
                Err(_) => {
                    anomalies.push(ShadowAnomaly {
                        code: "MD-INVALID-UOM".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: s4_entities.clone(),
                        record_id: format!("MARA:{matnr}"),
                        description: format!(
                            "S/4 MARA material '{matnr}' has invalid or missing base UoM '{}'",
                            row.meins
                        ),
                        remediation: format!(
                            "Update MARA-MEINS for '{matnr}' to a valid ISO/UN-CEFACT unit (e.g. EA, KG, M, L)"
                        ),
                        rescue_plan: None,
                    });
                }
            }

            if row.brgew > Decimal::ZERO {
                match Unit::parse(&row.gewei) {
                    Ok(u) if u.dimension() == Dimension::Mass => {}
                    _ => {
                        anomalies.push(ShadowAnomaly {
                            code: "MD-INVALID-WEIGHT-UOM".into(),
                            severity: AnomalySeverity::Warning,
                            category: AnomalyCategory::DirtyMasterData,
                            entities: s4_entities.clone(),
                            record_id: format!("MARA:{matnr}"),
                            description: format!(
                                "S/4 MARA material '{matnr}' specifies gross weight {} with invalid mass unit '{}'",
                                row.brgew, row.gewei
                            ),
                            remediation: format!(
                                "Set MARA-GEWEI for '{matnr}' to a valid mass unit (KG, G, LB, OZ)"
                            ),
                            rescue_plan: None,
                        });
                    }
                }
            }
        }

        // Validate STPO line UoMs and STPO vs child MARA dimension consistency.
        for item in &s4.stpo {
            let child = item.idnrk.trim();
            let plant_co = if item.werks.trim().is_empty() {
                s4_entities.clone()
            } else {
                vec![s4.resolve_company_for_plant(&item.werks)]
            };
            match Unit::parse(&item.meins) {
                Ok(stpo_unit) => {
                    if let Some(&child_unit) = mara_units.get(child)
                        && stpo_unit.dimension() != child_unit.dimension()
                    {
                        anomalies.push(ShadowAnomaly {
                            code: "MD-UOM-DIM-MISMATCH".into(),
                            severity: AnomalySeverity::Error,
                            category: AnomalyCategory::DirtyMasterData,
                            entities: plant_co,
                            record_id: format!("STPO:{}:{}:{}", item.stlnr, item.matnr, child),
                            description: format!(
                                "BOM '{}' item '{}' uses UoM '{}' ({:?}), incompatible with MARA base UoM '{}' ({:?})",
                                item.stlnr,
                                child,
                                item.meins,
                                stpo_unit.dimension(),
                                child_unit,
                                child_unit.dimension()
                            ),
                            remediation: format!(
                                "Align STPO-MEINS for component '{child}' with MARA dimension {:?}",
                                child_unit.dimension()
                            ),
                            rescue_plan: None,
                        });
                    }
                }
                Err(_) => {
                    anomalies.push(ShadowAnomaly {
                        code: "MD-INVALID-UOM".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: plant_co,
                        record_id: format!("STPO:{}:{}:{}", item.stlnr, item.matnr, child),
                        description: format!(
                            "BOM '{}' item '{}' has invalid or missing UoM '{}'",
                            item.stlnr, child, item.meins
                        ),
                        remediation: format!(
                            "Assign a valid unit of measure to STPO line for '{child}'"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }
    }

    for (matnr, count) in &mara_exact_counts {
        if *count > 1 {
            anomalies.push(ShadowAnomaly {
                code: "MD-DUP-MATNR".into(),
                severity: AnomalySeverity::Error,
                category: AnomalyCategory::DirtyMasterData,
                entities: s4_entities.clone(),
                record_id: format!("MARA:{matnr}"),
                description: format!(
                    "Duplicate S/4 MARA material master '{matnr}' appears {count} times"
                ),
                remediation: format!(
                    "Deduplicate MARA records for '{matnr}' and merge downstream plant/BOM references"
                ),
                rescue_plan: None,
            });
        }
    }

    for (norm, raws) in &mara_by_norm {
        if raws.len() > 1 {
            let list: Vec<&str> = raws.iter().map(String::as_str).collect();
            anomalies.push(ShadowAnomaly {
                code: "MD-SKU-COLLISION".into(),
                severity: AnomalySeverity::Error,
                category: AnomalyCategory::DirtyMasterData,
                entities: s4_entities.clone(),
                record_id: format!("MARA:NORM:{norm}"),
                description: format!(
                    "S/4 MARA contains colliding SKU variants [{}] normalizing to '{norm}'",
                    list.join(", ")
                ),
                remediation: format!(
                    "Consolidate duplicate material masters [{}] onto a single canonical PartId",
                    list.join(", ")
                ),
                rescue_plan: None,
            });
        }
    }

    // 1b. B1 OITM duplicates, cross-system SKU collisions, orphan U_CorpMatnr, UoM checks
    for b1 in &snapshot.b1_extracts {
        let mut oitm_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut oitm_by_corp: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut b1_entities_with_s4 = vec![b1.company_code.clone()];
        for co in &s4_entities {
            if !b1_entities_with_s4.contains(co) {
                b1_entities_with_s4.push(co.clone());
            }
        }

        for row in &b1.oitm {
            let code = row.item_code.trim().to_string();
            let corp = row.u_corp_matnr.trim().to_string();
            *oitm_counts.entry(code.clone()).or_insert(0) += 1;

            if !corp.is_empty() {
                oitm_by_corp
                    .entry(corp.clone())
                    .or_default()
                    .insert(code.clone());

                if !mara_raw_set.is_empty() && !mara_raw_set.contains(&corp) {
                    anomalies.push(ShadowAnomaly {
                        code: "MD-ORPHAN-XREF".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: b1_entities_with_s4.clone(),
                        record_id: format!("OITM:{}:{code}", b1.company_code),
                        description: format!(
                            "B1 item '{code}' in {} references U_CorpMatnr '{corp}', which does not exist in S/4 MARA",
                            b1.company_code
                        ),
                        remediation: format!(
                            "Correct OITM.U_CorpMatnr on '{code}' or create canonical material '{corp}' in S/4 MARA"
                        ),
                        rescue_plan: None,
                    });
                }

                // Direct code matches a DIFFERENT S/4 MARA record than U_CorpMatnr
                if mara_raw_set.contains(&code) && code != corp {
                    anomalies.push(ShadowAnomaly {
                        code: "MD-SKU-COLLISION".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: b1_entities_with_s4.clone(),
                        record_id: format!("OITM:{}:{code}", b1.company_code),
                        description: format!(
                            "SKU collision: B1 item '{code}' in {} shares code with S/4 MARA '{code}' yet cross-references U_CorpMatnr '{corp}'",
                            b1.company_code
                        ),
                        remediation: format!(
                            "Re-key B1 ItemCode '{code}' or reconcile U_CorpMatnr mapping with corporate MARA"
                        ),
                        rescue_plan: None,
                    });
                }
            } else {
                // Blank U_CorpMatnr: flag if normalized key collides with a different S/4 MARA SKU
                let norm = canonical_sku_key(&code);
                if let Some(s4_matches) = mara_by_norm.get(&norm)
                    && !s4_matches.contains(&code)
                {
                    let s4_list: Vec<&str> = s4_matches.iter().map(String::as_str).collect();
                    anomalies.push(ShadowAnomaly {
                        code: "MD-SKU-COLLISION".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: b1_entities_with_s4.clone(),
                        record_id: format!("OITM:{}:{code}", b1.company_code),
                        description: format!(
                            "Unmapped B1 item '{code}' in {} collides with S/4 MARA SKU [{}] (normalized '{norm}') without U_CorpMatnr",
                            b1.company_code,
                            s4_list.join(", ")
                        ),
                        remediation: format!(
                            "Populate OITM.U_CorpMatnr on '{code}' to link explicitly to corporate MARA [{}]",
                            s4_list.join(", ")
                        ),
                        rescue_plan: None,
                    });
                }
            }

            // Validate B1 InvntryUom and BuyUnitMsr
            let inv_unit = match Unit::parse(&row.invntry_uom) {
                Ok(u) => Some(u),
                Err(_) => {
                    anomalies.push(ShadowAnomaly {
                        code: "MD-INVALID-UOM".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DirtyMasterData,
                        entities: vec![b1.company_code.clone()],
                        record_id: format!("OITM:{}:{code}", b1.company_code),
                        description: format!(
                            "B1 item '{code}' in {} has invalid or missing InvntryUom '{}'",
                            b1.company_code, row.invntry_uom
                        ),
                        remediation: format!(
                            "Set OITM.InvntryUom for '{code}' to a valid unit (e.g. EA, KG, M, L)"
                        ),
                        rescue_plan: None,
                    });
                    None
                }
            };

            let buy_unit = if row.buy_unit_msr.trim().is_empty() {
                None
            } else {
                match Unit::parse(&row.buy_unit_msr) {
                    Ok(u) => Some(u),
                    Err(_) => {
                        anomalies.push(ShadowAnomaly {
                            code: "MD-INVALID-UOM".into(),
                            severity: AnomalySeverity::Error,
                            category: AnomalyCategory::DirtyMasterData,
                            entities: vec![b1.company_code.clone()],
                            record_id: format!("OITM:{}:{code}", b1.company_code),
                            description: format!(
                                "B1 item '{code}' in {} has invalid BuyUnitMsr '{}'",
                                b1.company_code, row.buy_unit_msr
                            ),
                            remediation: format!(
                                "Set OITM.BuyUnitMsr for '{code}' to a valid unit of measure"
                            ),
                            rescue_plan: None,
                        });
                        None
                    }
                }
            };

            if let (Some(iu), Some(bu)) = (inv_unit, buy_unit)
                && iu.dimension() != bu.dimension()
                && !matches!(bu, Unit::Pack | Unit::Roll | Unit::Set)
                && !matches!(iu, Unit::Pack | Unit::Roll | Unit::Set)
            {
                anomalies.push(ShadowAnomaly {
                    code: "MD-UOM-DIM-MISMATCH".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DirtyMasterData,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("OITM:{}:{code}", b1.company_code),
                    description: format!(
                        "B1 item '{code}' in {} has incompatible InvntryUom '{}' ({:?}) vs BuyUnitMsr '{}' ({:?})",
                        b1.company_code,
                        row.invntry_uom,
                        iu.dimension(),
                        row.buy_unit_msr,
                        bu.dimension()
                    ),
                    remediation: format!(
                        "Align OITM.BuyUnitMsr on '{code}' with inventory dimension {:?} or define explicit pack conversion",
                        iu.dimension()
                    ),
                    rescue_plan: None,
                });
            }

            // Cross-system MARA <-> OITM UoM dimension mismatch
            let linked_matnr = if !corp.is_empty() { &corp } else { &code };
            if let (Some(iu), Some(&mara_u)) = (inv_unit, mara_units.get(linked_matnr))
                && iu.dimension() != mara_u.dimension()
            {
                anomalies.push(ShadowAnomaly {
                    code: "MD-UOM-DIM-MISMATCH".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::DirtyMasterData,
                    entities: b1_entities_with_s4.clone(),
                    record_id: format!("XREF:{}:{code}->{linked_matnr}", b1.company_code),
                    description: format!(
                        "UoM dimension mismatch between S/4 MARA '{linked_matnr}' ('{}', {:?}) and B1 {} OITM '{code}' ('{}', {:?})",
                        mara_u,
                        mara_u.dimension(),
                        b1.company_code,
                        iu,
                        iu.dimension()
                    ),
                    remediation: format!(
                        "Standardize B1 item '{code}' inventory UoM to dimension {:?} (matching corporate MARA '{linked_matnr}') before federation cutover",
                        mara_u.dimension()
                    ),
                    rescue_plan: None,
                });
            }
        }

        for (code, count) in &oitm_counts {
            if *count > 1 {
                anomalies.push(ShadowAnomaly {
                    code: "MD-DUP-ITEMCODE".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DirtyMasterData,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("OITM:{}:{code}", b1.company_code),
                    description: format!(
                        "Duplicate B1 OITM ItemCode '{code}' in {} appears {count} times",
                        b1.company_code
                    ),
                    remediation: format!("Deduplicate OITM records for '{code}' in {}", b1.company_code),
                    rescue_plan: None,
                });
            }
        }

        for (corp, b1_codes) in &oitm_by_corp {
            if b1_codes.len() > 1 {
                let list: Vec<&str> = b1_codes.iter().map(String::as_str).collect();
                anomalies.push(ShadowAnomaly {
                    code: "MD-SKU-COLLISION".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DirtyMasterData,
                    entities: b1_entities_with_s4.clone(),
                    record_id: format!("OITM:{}:CORP:{corp}", b1.company_code),
                    description: format!(
                        "Multiple B1 shadow SKUs [{}] in {} map to the same corporate S/4 material '{corp}'",
                        list.join(", "),
                        b1.company_code
                    ),
                    remediation: format!(
                        "Merge duplicate regional B1 items [{}] into one canonical item linked to '{corp}'",
                        list.join(", ")
                    ),
                    rescue_plan: None,
                });
            }
        }
    }
}

// ============================================================================
// Detector 2: Drifted & Broken BOMs
// ============================================================================

fn detect_cycles(
    adj: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<Vec<String>> {
    // Iterative 3-color DFS using an explicit heap stack so arbitrarily deep BOM graphs never
    // overflow the call stack. Each discovered DFS back-edge `(u -> v)` is emitted as `[v, ..., u, v]`
    // so the final edge is always the exact back-edge; breaking every DFS back-edge is guaranteed
    // to eliminate 100% of cycles (including overlapping cycles) in a single pass.
    // 0 = unvisited, 1 = visiting (on active path), 2 = finished
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut path: Vec<&str> = Vec::new();
    let mut path_pos: BTreeMap<&str, usize> = BTreeMap::new();
    let mut seen_back_edges: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut cycles: Vec<Vec<String>> = Vec::new();
    let mut frames: Vec<(&str, Vec<&str>, usize)> = Vec::new();

    for start in adj.keys() {
        let start_str = start.as_str();
        if color.get(start_str).copied().unwrap_or(0) != 0 {
            continue;
        }
        color.insert(start_str, 1);
        path_pos.insert(start_str, path.len());
        path.push(start_str);
        let start_neighbors: Vec<&str> = adj
            .get(start_str)
            .map(|s| s.iter().map(String::as_str).collect())
            .unwrap_or_default();
        frames.push((start_str, start_neighbors, 0));

        while let Some((u, neighbors, next_idx)) = frames.last_mut() {
            let u = *u;
            if *next_idx < neighbors.len() {
                let v = neighbors[*next_idx];
                *next_idx += 1;
                match color.get(v).copied().unwrap_or(0) {
                    0 => {
                        color.insert(v, 1);
                        path_pos.insert(v, path.len());
                        path.push(v);
                        let v_neighbors: Vec<&str> = adj
                            .get(v)
                            .map(|s| s.iter().map(String::as_str).collect())
                            .unwrap_or_default();
                        frames.push((v, v_neighbors, 0));
                    }
                    1 => {
                        if let Some(&pos) = path_pos.get(v)
                            && seen_back_edges.insert((u, v))
                        {
                            let mut display: Vec<String> =
                                path[pos..].iter().map(|s| (*s).to_string()).collect();
                            display.push(v.to_string());
                            cycles.push(display);
                        }
                    }
                    _ => {}
                }
            } else {
                frames.pop();
                path.pop();
                path_pos.remove(u);
                color.insert(u, 2);
            }
        }
    }
    cycles
}

fn audit_drifted_and_broken_boms(
    snapshot: &SapLandscapeSnapshot,
    anomalies: &mut Vec<ShadowAnomaly>,
) {
    let mara_index = build_mara_index(snapshot);
    let s4_entities = all_s4_companies(snapshot);

    // Map STKO STLNR -> (WERKS, STLAN, STLAL) for STPO rows and track plant-specific BOM header overrides.
    let mut stlnr_plant: BTreeMap<String, String> = BTreeMap::new();
    let mut stlnr_usage_alt: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut plant_bom_headers: BTreeMap<PlantId, BTreeSet<(String, String, String)>> =
        BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for hdr in &s4.stko {
            let stlnr = hdr.stlnr.trim().to_string();
            let werks = hdr.werks.trim().to_string();
            let stlan = hdr.stlan.trim().to_string();
            let stlal = hdr.stlal.trim().to_string();
            let matnr = hdr.matnr.trim().to_string();
            stlnr_usage_alt.insert(stlnr.clone(), (stlan.clone(), stlal.clone()));
            if !werks.is_empty() {
                stlnr_plant.insert(stlnr, werks.clone());
                let active_hdr = match (hdr.datuv, hdr.datub) {
                    (Some(from), Some(to)) => snapshot.as_of_date >= from && snapshot.as_of_date <= to,
                    (Some(from), None) => snapshot.as_of_date >= from,
                    (None, Some(to)) => snapshot.as_of_date <= to,
                    (None, None) => true,
                };
                if active_hdr && !matnr.is_empty() {
                    plant_bom_headers
                        .entry(PlantId::from(werks.as_str()))
                        .or_default()
                        .insert((matnr, stlan, stlal));
                }
            }
        }
    }

    // Track S/4 BOMs by (company, plant) and global S/4 adjacency for cycle/phantom/drift checks.
    // s4_boms[(company, plant)][parent][child] = (qty, Option<Unit>)
    type BomMap = BTreeMap<String, BTreeMap<String, (Decimal, Option<Unit>)>>;
    let mut s4_boms_by_scope: BTreeMap<(CompanyCode, PlantId), BomMap> = BTreeMap::new();
    let mut s4_global_edges: Vec<(String, String, String, String)> = Vec::new();
    let mut s4_children_any_plant: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut s4_children_by_plant: BTreeMap<(PlantId, String), BTreeSet<String>> = BTreeMap::new();
    let mut s4_mard_stock: BTreeMap<(PlantId, String), Decimal> = BTreeMap::new();
    let mut s4_phantoms: BTreeMap<(CompanyCode, PlantId, String), BTreeSet<String>> =
        BTreeMap::new();

    for s4 in &snapshot.s4_extracts {
        for m in &s4.mard {
            let plant = PlantId::from(m.werks.trim());
            let matnr = m.matnr.trim().to_string();
            let entry = s4_mard_stock.entry((plant, matnr)).or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(m.total_stock());
        }

        for marc in &s4.marc {
            let plant = PlantId::from(marc.werks.trim());
            let co = s4.resolve_company_for_plant(&marc.werks);
            let matnr = marc.matnr.trim().to_string();
            if marc.is_phantom() {
                s4_phantoms
                    .entry((co.clone(), plant.clone(), matnr.clone()))
                    .or_default()
                    .insert("MARC.SOBSL=50".to_string());
                if marc.beskz.trim().eq_ignore_ascii_case("F") {
                    anomalies.push(ShadowAnomaly {
                        code: "BOM-BROKEN-PHANTOM".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DriftedOrBrokenBom,
                        entities: vec![co],
                        record_id: format!("MARC:{}:{matnr}", plant),
                        description: format!(
                            "Material '{matnr}' at plant '{plant}' is configured as Phantom (SOBSL=50) while marked External Procurement (BESKZ=F)"
                        ),
                        remediation: format!(
                            "Set MARC-BESKZ='E' for phantom assembly '{matnr}' at '{plant}' or remove SOBSL=50"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        for item in &s4.stpo {
            let parent = item.matnr.trim().to_string();
            let child = item.idnrk.trim().to_string();
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim().to_string()
            } else {
                stlnr_plant
                    .get(item.stlnr.trim())
                    .cloned()
                    .unwrap_or_else(|| "GLOBAL".to_string())
            };
            let plant = PlantId::from(werks.as_str());
            let co = if werks == "GLOBAL" {
                s4_entities
                    .first()
                    .cloned()
                    .unwrap_or_else(|| CompanyCode::from("S4"))
            } else {
                s4.resolve_company_for_plant(&werks)
            };

            if let (Some(from), Some(to)) = (item.datuv, item.datub)
                && from > to
            {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-DATES".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co.clone()],
                    record_id: format!("STPO:{}:{parent}:{child}", item.stlnr),
                    description: format!(
                        "BOM '{}' line '{parent} -> {child}' has inverted validity window ({from} > {to})",
                        item.stlnr
                    ),
                    remediation: "Correct STPO DATUV/DATUB validity dates".into(),
                    rescue_plan: None,
                });
            }

            if !item.is_active_on(snapshot.as_of_date) {
                continue;
            }

            if item.menge <= Decimal::ZERO {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-QTY".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co.clone()],
                    record_id: format!("STPO:{}:{parent}:{child}", item.stlnr),
                    description: format!(
                        "BOM '{}' line '{parent} -> {child}' has non-positive quantity {}",
                        item.stlnr, item.menge
                    ),
                    remediation: "Set a positive component quantity in STPO-MENGE or delete the obsolete line".into(),
                    rescue_plan: None,
                });
            }

            if !mara_index.is_empty() && !mara_index.contains_key(&parent) {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-MISSING-PARENT".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co.clone()],
                    record_id: format!("STPO:{}:{parent}", item.stlnr),
                    description: format!(
                        "BOM '{}' references parent material '{parent}' which is missing from S/4 MARA",
                        item.stlnr
                    ),
                    remediation: format!("Create material master '{parent}' in MARA or archive orphaned BOM '{}'", item.stlnr),
                    rescue_plan: None,
                });
            }

            if !mara_index.is_empty() && !mara_index.contains_key(&child) {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-MISSING-CHILD".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co.clone()],
                    record_id: format!("STPO:{}:{parent}:{child}", item.stlnr),
                    description: format!(
                        "BOM '{}' for parent '{parent}' references missing child part '{child}' not present in S/4 MARA",
                        item.stlnr
                    ),
                    remediation: format!("Create MARA record for '{child}' or replace obsolete child line on BOM '{}'", item.stlnr),
                    rescue_plan: None,
                });
            }

            if item.is_phantom() {
                s4_phantoms
                    .entry((co.clone(), plant.clone(), child.clone()))
                    .or_default()
                    .insert(format!("STPO:{}:DUMPS=X", item.stlnr));
            }

            s4_children_any_plant
                .entry(parent.clone())
                .or_default()
                .insert(child.clone());
            s4_children_by_plant
                .entry((plant.clone(), parent.clone()))
                .or_default()
                .insert(child.clone());

            let (stlan, stlal) = stlnr_usage_alt
                .get(item.stlnr.trim())
                .cloned()
                .unwrap_or_default();
            if werks == "GLOBAL" {
                s4_global_edges.push((parent.clone(), child.clone(), stlan, stlal));
            } else {
                plant_bom_headers
                    .entry(plant.clone())
                    .or_default()
                    .insert((parent.clone(), stlan, stlal));
            }

            let unit = Unit::parse(&item.meins).ok();
            let entry = s4_boms_by_scope
                .entry((co.clone(), plant.clone()))
                .or_default()
                .entry(parent.clone())
                .or_default()
                .entry(child.clone())
                .or_insert((Decimal::ZERO, unit));
            match entry.0.checked_add(item.menge) {
                Some(sum) => entry.0 = sum,
                None => {
                    entry.0 = entry.0.saturating_add(item.menge);
                    anomalies.push(ShadowAnomaly {
                        code: "BOM-QTY-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::DriftedOrBrokenBom,
                        entities: vec![co],
                        record_id: format!("STPO:{}:{parent}:{child}", item.stlnr),
                        description: format!(
                            "S/4 STPO component quantity sum overflow for '{parent} -> {child}' in plant '{plant}'"
                        ),
                        remediation: format!(
                            "Verify STPO MENGE quantities for '{parent} -> {child}' in BOM '{}'",
                            item.stlnr
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }
    }

    // 2a. S/4 BOM Cycles (GLOBAL scope + per named plant with applicable GLOBAL BOMs merged)
    let mut global_cycles: BTreeSet<Vec<String>> = BTreeSet::new();
    for ((co, plant), bom_map) in &s4_boms_by_scope {
        if plant.as_str() != "GLOBAL" {
            continue;
        }
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (parent, children) in bom_map {
            for child in children.keys() {
                adj.entry(parent.clone()).or_default().insert(child.clone());
            }
        }
        for cycle in detect_cycles(&adj) {
            global_cycles.insert(cycle.clone());
            let path = cycle.join(" -> ");
            anomalies.push(ShadowAnomaly {
                code: "BOM-CYCLE".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::DriftedOrBrokenBom,
                entities: vec![co.clone()],
                record_id: format!("STPO:{plant}:CYCLE:{}", cycle[0]),
                description: format!("Circular BOM dependency detected in S/4 plant '{plant}': {path}"),
                remediation: format!(
                    "Break the circular parent-child BOM link in '{path}' before MRP/cost rollup"
                ),
                rescue_plan: None,
            });
        }
    }

    for ((co, plant), bom_map) in &s4_boms_by_scope {
        if plant.as_str() == "GLOBAL" {
            continue;
        }
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (parent, children) in bom_map {
            for child in children.keys() {
                adj.entry(parent.clone()).or_default().insert(child.clone());
            }
        }
        let overridden = plant_bom_headers.get(plant);
        for (g_parent, g_child, g_stlan, g_stlal) in &s4_global_edges {
            let is_overridden = overridden.is_some_and(|set| {
                set.contains(&(g_parent.clone(), g_stlan.clone(), g_stlal.clone()))
            });
            if !is_overridden {
                adj.entry(g_parent.clone())
                    .or_default()
                    .insert(g_child.clone());
            }
        }
        for cycle in detect_cycles(&adj) {
            if global_cycles.contains(&cycle) {
                continue;
            }
            let path = cycle.join(" -> ");
            anomalies.push(ShadowAnomaly {
                code: "BOM-CYCLE".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::DriftedOrBrokenBom,
                entities: vec![co.clone()],
                record_id: format!("STPO:{plant}:CYCLE:{}", cycle[0]),
                description: format!("Circular BOM dependency detected in S/4 plant '{plant}': {path}"),
                remediation: format!(
                    "Break the circular parent-child BOM link in '{path}' before MRP/cost rollup"
                ),
                rescue_plan: None,
            });
        }
    }

    // 2b. S/4 Broken Phantoms (empty child BOM or carries physical MARD stock)
    for ((co, plant, matnr), sources) in &s4_phantoms {
        let src_desc: Vec<&str> = sources.iter().map(String::as_str).collect();
        let has_children = s4_children_by_plant
            .get(&(plant.clone(), matnr.clone()))
            .is_some_and(|c| !c.is_empty())
            || s4_children_any_plant
                .get(matnr)
                .is_some_and(|c| !c.is_empty());

        if !has_children {
            anomalies.push(ShadowAnomaly {
                code: "BOM-BROKEN-PHANTOM".into(),
                severity: AnomalySeverity::Error,
                category: AnomalyCategory::DriftedOrBrokenBom,
                entities: vec![co.clone()],
                record_id: format!("PHANTOM:{plant}:{matnr}"),
                description: format!(
                    "Phantom assembly '{matnr}' at plant '{plant}' ({}) has no active child BOM items in STPO",
                    src_desc.join(", ")
                ),
                remediation: format!(
                    "Add child BOM lines for phantom '{matnr}' or clear phantom flag SOBSL=50 / DUMPS=X"
                ),
                rescue_plan: None,
            });
        }

        let stock_qty = s4_mard_stock
            .get(&(plant.clone(), matnr.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        if stock_qty > snapshot.config.qty_tolerance {
            anomalies.push(ShadowAnomaly {
                code: "BOM-BROKEN-PHANTOM".into(),
                severity: AnomalySeverity::Error,
                category: AnomalyCategory::DriftedOrBrokenBom,
                entities: vec![co.clone()],
                record_id: format!("PHANTOM-STOCK:{plant}:{matnr}"),
                description: format!(
                    "Phantom assembly '{matnr}' at plant '{plant}' ({}) holds {stock_qty} units of physical stock in MARD",
                    src_desc.join(", ")
                ),
                remediation: format!(
                    "Issue or convert physical stock ({stock_qty}) of phantom '{matnr}' at '{plant}', or promote it to a stocked HALB subassembly"
                ),
                rescue_plan: None,
            });
        }
    }

    // 2c. B1 BOM validation (cycles, missing children, broken phantoms) + cross-entity drift vs S/4
    for b1 in &snapshot.b1_extracts {
        let oitm_set: BTreeSet<String> = b1
            .oitm
            .iter()
            .map(|r| r.item_code.trim().to_string())
            .collect();
        let oitm_units: BTreeMap<String, Option<Unit>> = b1
            .oitm
            .iter()
            .map(|r| (r.item_code.trim().to_string(), Unit::parse(&r.invntry_uom).ok()))
            .collect();
        let sku_to_corp = build_b1_sku_to_corp(b1);

        let mut b1_raw_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut b1_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut b1_canon_boms: BomMap = BTreeMap::new();
        let mut b1_phantoms: BTreeSet<String> = BTreeSet::new();
        let mut b1_stock_by_item: BTreeMap<String, Decimal> = BTreeMap::new();
        for w in &b1.oitw {
            let entry = b1_stock_by_item
                .entry(w.item_code.trim().to_string())
                .or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(w.on_hand);
        }

        for line in &b1.itt1 {
            let father = line.father.trim().to_string();
            let child = line.code.trim().to_string();

            if line.quantity <= Decimal::ZERO {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-QTY".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:{father}:{child}", b1.company_code),
                    description: format!(
                        "B1 ITT1 line '{father} -> {child}' in {} has non-positive quantity {}",
                        b1.company_code, line.quantity
                    ),
                    remediation: "Set a positive component quantity in B1 ITT1".into(),
                    rescue_plan: None,
                });
            }

            if !oitm_set.is_empty() && !oitm_set.contains(&father) {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-MISSING-PARENT".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:{father}", b1.company_code),
                    description: format!(
                        "B1 ITT1 parent '{father}' in {} is missing from OITM",
                        b1.company_code
                    ),
                    remediation: format!("Create OITM record for '{father}' or remove orphan ITT1 lines"),
                    rescue_plan: None,
                });
            }

            if !oitm_set.is_empty() && !oitm_set.contains(&child) {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-MISSING-CHILD".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:{father}:{child}", b1.company_code),
                    description: format!(
                        "B1 ITT1 BOM '{father}' in {} references missing child item '{child}' not in OITM",
                        b1.company_code
                    ),
                    remediation: format!("Create OITM item '{child}' in {} or fix ITT1 component code", b1.company_code),
                    rescue_plan: None,
                });
            }

            if line.is_phantom() {
                b1_phantoms.insert(child.clone());
            }

            b1_raw_adj
                .entry(father.clone())
                .or_default()
                .insert(child.clone());

            let canon_parent = sku_to_corp.get(&father).cloned().unwrap_or(father);
            let canon_child = sku_to_corp.get(&child).cloned().unwrap_or_else(|| child.clone());
            b1_adj
                .entry(canon_parent.clone())
                .or_default()
                .insert(canon_child.clone());

            if line.quantity <= Decimal::ZERO {
                continue;
            }
            let unit = oitm_units.get(&child).copied().flatten();
            let entry = b1_canon_boms
                .entry(canon_parent.clone())
                .or_default()
                .entry(canon_child.clone())
                .or_insert((Decimal::ZERO, unit));
            match entry.0.checked_add(line.quantity) {
                Some(sum) => entry.0 = sum,
                None => {
                    entry.0 = entry.0.saturating_add(line.quantity);
                    anomalies.push(ShadowAnomaly {
                        code: "BOM-QTY-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::DriftedOrBrokenBom,
                        entities: vec![b1.company_code.clone()],
                        record_id: format!("ITT1:{}:{canon_parent}:{canon_child}", b1.company_code),
                        description: format!(
                            "B1 ITT1 component quantity sum overflow for '{canon_parent} -> {canon_child}' in {}",
                            b1.company_code
                        ),
                        remediation: format!(
                            "Verify ITT1 quantities for '{canon_parent} -> {canon_child}' in {}",
                            b1.company_code
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        // B1 Cycles
        for cycle in detect_cycles(&b1_adj) {
            let path = cycle.join(" -> ");
            anomalies.push(ShadowAnomaly {
                code: "BOM-CYCLE".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::DriftedOrBrokenBom,
                entities: vec![b1.company_code.clone()],
                record_id: format!("ITT1:{}:CYCLE:{}", b1.company_code, cycle[0]),
                description: format!(
                    "Circular BOM dependency detected in B1 {} ({}): {path}",
                    b1.company_code, b1.plant_id
                ),
                remediation: format!("Break circular B1 ITT1 link in '{path}'"),
                rescue_plan: None,
            });
        }

        // B1 Broken Phantoms
        for phantom_item in &b1_phantoms {
            if !b1_raw_adj.get(phantom_item).is_some_and(|c| !c.is_empty()) {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-BROKEN-PHANTOM".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:PHANTOM:{phantom_item}", b1.company_code),
                    description: format!(
                        "B1 phantom item '{phantom_item}' (IssueMthd=P) in {} has no child ITT1 explosion",
                        b1.company_code
                    ),
                    remediation: format!(
                        "Define child ITT1 lines for '{phantom_item}' in {} or switch IssueMthd to Backflush/Manual",
                        b1.company_code
                    ),
                    rescue_plan: None,
                });
            }
            let on_hand = b1_stock_by_item
                .get(phantom_item)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if on_hand > snapshot.config.qty_tolerance {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-BROKEN-PHANTOM".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:PHANTOM-STOCK:{phantom_item}", b1.company_code),
                    description: format!(
                        "B1 phantom item '{phantom_item}' in {} holds {on_hand} units in OITW",
                        b1.company_code
                    ),
                    remediation: format!(
                        "Clear stock ({on_hand}) on B1 phantom '{phantom_item}' or change IssueMthd from P"
                    ),
                    rescue_plan: None,
                });
            }
        }

        // Cross-entity BOM drift between each S/4 plant and this regional B1 entity
        for ((s4_co, s4_plant), s4_bom) in &s4_boms_by_scope {
            for (parent, b1_children) in &b1_canon_boms {
                let Some(s4_children) = s4_bom.get(parent) else {
                    continue;
                };
                let mut missing_in_b1 = Vec::new();
                let mut extra_in_b1 = Vec::new();
                let mut qty_diffs = Vec::new();

                for (child, (s4_qty, s4_unit)) in s4_children {
                    match b1_children.get(child) {
                        None => missing_in_b1.push(format!("{child} (qty {s4_qty})")),
                        Some((b1_qty, b1_unit)) => {
                            let comparable_b1_qty = match (*s4_unit, *b1_unit) {
                                (Some(su), Some(bu)) if su != bu => Qty::new(*b1_qty, bu)
                                    .convert_to(su)
                                    .map(|q| q.value)
                                    .unwrap_or(*b1_qty),
                                _ => *b1_qty,
                            };
                            let qty_drift = match s4_qty.checked_sub(comparable_b1_qty) {
                                Some(diff) => diff.abs() > snapshot.config.qty_tolerance,
                                None => true,
                            };
                            if qty_drift {
                                qty_diffs.push(format!(
                                    "{child} (S/4={s4_qty}, B1={b1_qty})"
                                ));
                            }
                        }
                    }
                }
                for (child, (b1_qty, _)) in b1_children {
                    if !s4_children.contains_key(child) {
                        extra_in_b1.push(format!("{child} (qty {b1_qty})"));
                    }
                }

                if !missing_in_b1.is_empty() || !extra_in_b1.is_empty() || !qty_diffs.is_empty() {
                    let mut parts = Vec::new();
                    if !missing_in_b1.is_empty() {
                        parts.push(format!("missing in B1: [{}]", missing_in_b1.join(", ")));
                    }
                    if !extra_in_b1.is_empty() {
                        parts.push(format!("extra/obsolete in B1: [{}]", extra_in_b1.join(", ")));
                    }
                    if !qty_diffs.is_empty() {
                        parts.push(format!("qty drift: [{}]", qty_diffs.join(", ")));
                    }
                    anomalies.push(ShadowAnomaly {
                        code: "BOM-CROSS-ENTITY-DRIFT".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::DriftedOrBrokenBom,
                        entities: vec![s4_co.clone(), b1.company_code.clone()],
                        record_id: format!("BOM-DRIFT:{s4_plant}->{}:{parent}", b1.plant_id),
                        description: format!(
                            "BOM version drift for '{parent}' between S/4 {s4_co} ({s4_plant}) and B1 {} ({}): {}",
                            b1.company_code,
                            b1.plant_id,
                            parts.join("; ")
                        ),
                        remediation: format!(
                            "Propagate S/4 engineering BOM revision for '{parent}' from {s4_plant} to B1 {} ({}) or promote unified Git BOM",
                            b1.company_code, b1.plant_id
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }
    }
}

// ============================================================================
// Detector 3: CAD <-> ERP Drift
// ============================================================================

#[derive(Debug, Clone)]
struct ErpBomComponent {
    child: String,
    qty: Decimal,
    unit: Option<Unit>,
    is_phantom: bool,
}

fn audit_cad_erp_drift(snapshot: &SapLandscapeSnapshot, anomalies: &mut Vec<ShadowAnomaly>) {
    if snapshot.cad_scenes.is_empty() {
        return;
    }

    let s4_entities = all_s4_companies(snapshot);

    // Build canonical uppercase lookup for known ERP parts so CAD solid names match case-insensitively.
    let mut upper_to_canonical: BTreeMap<String, PartId> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for m in &s4.mara {
            let p = m.matnr.trim();
            upper_to_canonical
                .entry(p.to_ascii_uppercase())
                .or_insert_with(|| PartId::from(p));
        }
        for item in &s4.stpo {
            let c = item.idnrk.trim();
            upper_to_canonical
                .entry(c.to_ascii_uppercase())
                .or_insert_with(|| PartId::from(c));
        }
    }
    for b1 in &snapshot.b1_extracts {
        for item in &b1.oitm {
            let target = if item.u_corp_matnr.trim().is_empty() {
                item.item_code.trim()
            } else {
                item.u_corp_matnr.trim()
            };
            upper_to_canonical
                .entry(target.to_ascii_uppercase())
                .or_insert_with(|| PartId::from(target));
            upper_to_canonical
                .entry(item.item_code.trim().to_ascii_uppercase())
                .or_insert_with(|| PartId::from(target));
        }
    }

    // Collect phantom part set and plant-scoped + global STPO children.
    let mut stlnr_plant: BTreeMap<String, String> = BTreeMap::new();
    let mut marc_phantoms: BTreeSet<(String, String)> = BTreeSet::new();
    let mut global_phantoms: BTreeSet<String> = BTreeSet::new();
    for s4 in &snapshot.s4_extracts {
        for hdr in &s4.stko {
            if !hdr.werks.trim().is_empty() {
                stlnr_plant.insert(hdr.stlnr.trim().to_string(), hdr.werks.trim().to_string());
            }
        }
        for marc in &s4.marc {
            if marc.is_phantom() {
                marc_phantoms.insert((marc.werks.trim().to_string(), marc.matnr.trim().to_string()));
                global_phantoms.insert(marc.matnr.trim().to_string());
            }
        }
    }

    let mut bom_by_plant: BTreeMap<(String, String), Vec<ErpBomComponent>> = BTreeMap::new();
    let mut bom_global: BTreeMap<String, Vec<ErpBomComponent>> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for item in &s4.stpo {
            if !item.is_active_on(snapshot.as_of_date) || item.menge <= Decimal::ZERO {
                continue;
            }
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim().to_string()
            } else {
                stlnr_plant
                    .get(item.stlnr.trim())
                    .cloned()
                    .unwrap_or_default()
            };
            let parent = item.matnr.trim().to_string();
            let child = item.idnrk.trim().to_string();
            let is_phantom = item.is_phantom()
                || marc_phantoms.contains(&(werks.clone(), child.clone()))
                || global_phantoms.contains(&child);
            let comp = ErpBomComponent {
                child,
                qty: item.menge,
                unit: Unit::parse(&item.meins).ok(),
                is_phantom,
            };
            if !werks.is_empty() {
                bom_by_plant
                    .entry((werks, parent.clone()))
                    .or_default()
                    .push(comp.clone());
            }
            bom_global.entry(parent).or_default().push(comp);
        }
    }

    for attachment in &snapshot.cad_scenes {
        let mut cad_counts: BTreeMap<PartId, u32> = BTreeMap::new();
        for solid in &attachment.scene.solids {
            let bname = body_name(&solid.name).trim();
            if bname.is_empty() {
                continue;
            }
            let part_id = if let Some(mapped) = snapshot.config.cad_part_map.get(bname) {
                mapped.clone()
            } else if let Some(canon) = upper_to_canonical.get(&bname.to_ascii_uppercase()) {
                canon.clone()
            } else {
                PartId::from(bname)
            };
            *cad_counts.entry(part_id).or_insert(0) += 1;
        }

        let plant_str = attachment
            .plant
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        let scope_entities = if let Some(p) = &attachment.plant {
            let mut found = Vec::new();
            for s4 in &snapshot.s4_extracts {
                if s4.plant_to_company.contains_key(p) {
                    found.push(s4.resolve_company_for_plant(p.as_str()));
                }
            }
            for b1 in &snapshot.b1_extracts {
                if &b1.plant_id == p {
                    found.push(b1.company_code.clone());
                }
            }
            if found.is_empty() {
                vec![normalize_company_code(p.as_str())]
            } else {
                found
            }
        } else {
            s4_entities.clone()
        };

        struct BomLookup<'a> {
            plant: &'a str,
            by_plant: &'a BTreeMap<(String, String), Vec<ErpBomComponent>>,
            global: &'a BTreeMap<String, Vec<ErpBomComponent>>,
        }

        impl<'a> BomLookup<'a> {
            fn children(&self, parent: &str) -> Option<&'a [ErpBomComponent]> {
                if !self.plant.is_empty()
                    && let Some(v) = self
                        .by_plant
                        .get(&(self.plant.to_string(), parent.to_string()))
                {
                    return Some(v.as_slice());
                }
                self.global.get(parent).map(Vec::as_slice)
            }
        }

        let lookup = BomLookup {
            plant: &plant_str,
            by_plant: &bom_by_plant,
            global: &bom_global,
        };

        // Collect effective physical ERP BOM components for this scene (exploding phantoms and
        // non-phantom subassemblies whose descendants are modeled as individual CAD solids)
        // in O(V + E) time using reverse reachability + topological DAG DP.
        let mut erp_parts: BTreeMap<PartId, (Decimal, Option<Unit>)> = BTreeMap::new();
        let mut cad_bom_overflows: BTreeSet<PartId> = BTreeSet::new();

        fn expand_for_cad_dag(
            root: &str,
            cad_counts: &BTreeMap<PartId, u32>,
            ignored: &BTreeSet<PartId>,
            lookup: &BomLookup<'_>,
            out: &mut BTreeMap<PartId, (Decimal, Option<Unit>)>,
            overflows: &mut BTreeSet<PartId>,
        ) {
            // Step 1: Discover all nodes reachable from `root` and build reverse edges for
            // O(V + E) computation of `has_cad_descendant`.
            let mut reachable: BTreeSet<String> = BTreeSet::new();
            let mut rev_adj: HashMap<String, Vec<String>> = HashMap::new();
            let mut bfs = VecDeque::new();
            reachable.insert(root.to_string());
            bfs.push_back(root.to_string());
            while let Some(u) = bfs.pop_front() {
                if let Some(children) = lookup.children(&u) {
                    for c in children {
                        rev_adj.entry(c.child.clone()).or_default().push(u.clone());
                        if reachable.insert(c.child.clone()) {
                            bfs.push_back(c.child.clone());
                        }
                    }
                }
            }

            // Step 2: Reverse BFS from every reachable node present in `cad_counts` to mark
            // every ancestor that has at least one CAD descendant (O(V + E), cycle-safe).
            let mut has_cad_desc: HashMap<String, bool> = HashMap::new();
            let mut rqueue = VecDeque::new();
            let mut rqueued: BTreeSet<String> = BTreeSet::new();
            for node in &reachable {
                if cad_counts.contains_key(&PartId::from(node.as_str()))
                    && rqueued.insert(node.clone())
                {
                    rqueue.push_back(node.clone());
                }
            }
            while let Some(v) = rqueue.pop_front() {
                if let Some(parents) = rev_adj.get(&v) {
                    for p in parents {
                        has_cad_desc.insert(p.clone(), true);
                        if rqueued.insert(p.clone()) {
                            rqueue.push_back(p.clone());
                        }
                    }
                }
            }

            // Step 3: Build the reachable expansion graph from `root`.
            let mut exp_nodes: BTreeSet<String> = BTreeSet::new();
            let mut exp_edges: HashMap<String, Vec<(String, Decimal)>> = HashMap::new();
            let mut leaf_edges: HashMap<String, Vec<(PartId, Decimal, Option<Unit>)>> =
                HashMap::new();
            let mut in_degree: HashMap<String, usize> = HashMap::new();

            exp_nodes.insert(root.to_string());
            in_degree.insert(root.to_string(), 0);
            let mut discover = VecDeque::new();
            discover.push_back(root.to_string());

            while let Some(u) = discover.pop_front() {
                if let Some(children) = lookup.children(&u) {
                    for comp in children {
                        let pid = PartId::from(comp.child.as_str());
                        if ignored.contains(&pid) {
                            continue;
                        }
                        let sub_has_bom =
                            lookup.children(&comp.child).is_some_and(|v| !v.is_empty());
                        let should_expand = sub_has_bom
                            && (comp.is_phantom
                                || (!cad_counts.contains_key(&pid)
                                    && has_cad_desc
                                        .get(&comp.child)
                                        .copied()
                                        .unwrap_or(false)));
                        if should_expand {
                            exp_edges
                                .entry(u.clone())
                                .or_default()
                                .push((comp.child.clone(), comp.qty));
                            *in_degree.entry(comp.child.clone()).or_insert(0) += 1;
                            if exp_nodes.insert(comp.child.clone()) {
                                discover.push_back(comp.child.clone());
                            }
                        } else {
                            leaf_edges
                                .entry(u.clone())
                                .or_default()
                                .push((pid, comp.qty, comp.unit));
                        }
                    }
                }
            }

            // Step 4: Topological DP (Kahn's algorithm) to accumulate exact path multipliers in O(V + E).
            let mut mult: HashMap<String, Decimal> = HashMap::new();
            let mut node_overflowed: BTreeSet<String> = BTreeSet::new();
            mult.insert(root.to_string(), Decimal::ONE);

            let mut ready = VecDeque::new();
            for node in &exp_nodes {
                if in_degree.get(node).copied().unwrap_or(0) == 0 {
                    ready.push_back(node.clone());
                }
            }
            let mut processed: BTreeSet<String> = BTreeSet::new();

            loop {
                while let Some(u) = ready.pop_front() {
                    if !processed.insert(u.clone()) {
                        continue;
                    }
                    let m = mult.get(&u).copied().unwrap_or(Decimal::ZERO);
                    let ovf = node_overflowed.contains(&u);

                    if let Some(leaves) = leaf_edges.get(&u) {
                        for (pid, qty, unit) in leaves {
                            let scaled_qty = match m.checked_mul(*qty) {
                                Some(v) => {
                                    if ovf {
                                        overflows.insert(pid.clone());
                                    }
                                    v
                                }
                                None => {
                                    overflows.insert(pid.clone());
                                    m.saturating_mul(*qty)
                                }
                            };
                            let e = out.entry(pid.clone()).or_insert((Decimal::ZERO, *unit));
                            match e.0.checked_add(scaled_qty) {
                                Some(sum) => e.0 = sum,
                                None => {
                                    overflows.insert(pid.clone());
                                    e.0 = e.0.saturating_add(scaled_qty);
                                }
                            }
                        }
                    }

                    if let Some(edges) = exp_edges.get(&u) {
                        for (v, qty) in edges {
                            if !processed.contains(v) {
                                let contrib = match m.checked_mul(*qty) {
                                    Some(val) => {
                                        if ovf {
                                            node_overflowed.insert(v.clone());
                                        }
                                        val
                                    }
                                    None => {
                                        node_overflowed.insert(v.clone());
                                        m.saturating_mul(*qty)
                                    }
                                };
                                let entry = mult.entry(v.clone()).or_insert(Decimal::ZERO);
                                match entry.checked_add(contrib) {
                                    Some(sum) => *entry = sum,
                                    None => {
                                        node_overflowed.insert(v.clone());
                                        *entry = entry.saturating_add(contrib);
                                    }
                                }
                                if let Some(deg) = in_degree.get_mut(v) {
                                    *deg = deg.saturating_sub(1);
                                    if *deg == 0 {
                                        ready.push_back(v.clone());
                                    }
                                }
                            }
                        }
                    }
                }

                // If a broken cyclic BOM prevented Kahn's algorithm from draining every node,
                // deterministically break one cycle edge at the first unprocessed node with positive multiplier.
                if let Some(next_cyclic) = exp_nodes
                    .iter()
                    .find(|n| {
                        !processed.contains(*n)
                            && mult.get(*n).copied().unwrap_or(Decimal::ZERO) > Decimal::ZERO
                    })
                    .cloned()
                {
                    ready.push_back(next_cyclic);
                } else {
                    break;
                }
            }
        }

        let scene_label = attachment
            .assembly_part_id
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| attachment.scene.digest.clone());

        if let Some(root) = &attachment.assembly_part_id {
            expand_for_cad_dag(
                root.as_str(),
                &cad_counts,
                &snapshot.config.cad_ignored_parts,
                &lookup,
                &mut erp_parts,
                &mut cad_bom_overflows,
            );
        } else {
            // Compare against all non-phantom leaf components across active BOMs.
            let parents: BTreeSet<&String> = bom_global.keys().collect();
            for children in bom_global.values() {
                for comp in children {
                    let pid = PartId::from(comp.child.as_str());
                    if comp.is_phantom
                        || parents.contains(&comp.child)
                        || snapshot.config.cad_ignored_parts.contains(&pid)
                    {
                        continue;
                    }
                    let e = erp_parts.entry(pid.clone()).or_insert((Decimal::ZERO, comp.unit));
                    match e.0.checked_add(comp.qty) {
                        Some(sum) => e.0 = sum,
                        None => {
                            cad_bom_overflows.insert(pid);
                            e.0 = e.0.saturating_add(comp.qty);
                        }
                    }
                }
            }
        }
        for ovf_part in cad_bom_overflows {
            anomalies.push(ShadowAnomaly {
                code: "BOM-QTY-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::CadErpDrift,
                entities: scope_entities.clone(),
                record_id: format!("BOM-CAD-OVF:{scene_label}:{ovf_part}"),
                description: format!(
                    "ERP BOM quantity explosion overflowed for component '{ovf_part}' in CAD scene '{scene_label}'"
                ),
                remediation: format!(
                    "Verify multi-level BOM quantities for '{ovf_part}' under '{scene_label}'"
                ),
                rescue_plan: None,
            });
        }

        // 3a. CAD solids unaccounted for in ERP BOM
        for (cad_part, count) in &cad_counts {
            if attachment.assembly_part_id.as_ref() == Some(cad_part) {
                continue;
            }
            if !erp_parts.contains_key(cad_part) {
                anomalies.push(ShadowAnomaly {
                    code: "CAD-UNACCOUNTED-SOLID".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::CadErpDrift,
                    entities: scope_entities.clone(),
                    record_id: format!("CAD:{scene_label}:{cad_part}"),
                    description: format!(
                        "3D CAD scene '{scene_label}' (digest '{}') contains {count} solid instance(s) of '{cad_part}' unaccounted for in the ERP BOM",
                        attachment.scene.digest
                    ),
                    remediation: format!(
                        "Add '{cad_part}' (qty {count}) to the ERP BOM via ECO or remove unapproved geometry from the 3D assembly"
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 3b. ERP BOM lines missing from 3D CAD scene + instance count mismatch
        for (erp_part, (erp_qty, erp_unit)) in &erp_parts {
            match cad_counts.get(erp_part) {
                None => {
                    anomalies.push(ShadowAnomaly {
                        code: "CAD-MISSING-FROM-SCENE".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::CadErpDrift,
                        entities: scope_entities.clone(),
                        record_id: format!("BOM-CAD:{scene_label}:{erp_part}"),
                        description: format!(
                            "ERP BOM for '{scene_label}' calls out '{erp_part}' (qty {erp_qty}) with no matching 3D solid in CAD scene (digest '{}')",
                            attachment.scene.digest
                        ),
                        remediation: format!(
                            "Remove obsolete BOM component '{erp_part}', mark it non-geometric if consumable, or add its solid to the 3D CAD assembly"
                        ),
                        rescue_plan: None,
                    });
                }
                Some(&cad_qty) => {
                    let is_count_ea = erp_unit.is_none_or(|u| u == Unit::Ea);
                    let cad_dec = Decimal::from(cad_qty);
                    if is_count_ea && (cad_dec - *erp_qty).abs() > snapshot.config.qty_tolerance {
                        anomalies.push(ShadowAnomaly {
                            code: "CAD-QTY-MISMATCH".into(),
                            severity: AnomalySeverity::Warning,
                            category: AnomalyCategory::CadErpDrift,
                            entities: scope_entities.clone(),
                            record_id: format!("CAD-QTY:{scene_label}:{erp_part}"),
                            description: format!(
                                "CAD solid instance count for '{erp_part}' in '{scene_label}' is {cad_qty}, but ERP BOM specifies qty {erp_qty}"
                            ),
                            remediation: format!(
                                "Reconcile BOM quantity ({erp_qty}) with 3D CAD instance count ({cad_qty}) for '{erp_part}'"
                            ),
                            rescue_plan: None,
                        });
                    }
                }
            }
        }
    }
}

// ============================================================================
// Detector 4: B1 <-> S/4 Intercompany Re-Keying Breaks
// ============================================================================

#[derive(Debug, Clone)]
struct S4SalesOrderView<'a> {
    company: CompanyCode,
    header: &'a crate::s4::VbakRow,
    lines: Vec<&'a crate::s4::VbapRow>,
    target_b1_entity: Option<CompanyCode>,
}

fn audit_intercompany_rekey_breaks(
    snapshot: &SapLandscapeSnapshot,
    anomalies: &mut Vec<ShadowAnomaly>,
) {
    let b1_company_set: BTreeSet<CompanyCode> = snapshot
        .b1_extracts
        .iter()
        .map(|b| normalize_company_code(b.company_code.as_str()))
        .collect();

    // Index all S/4 VBAK + VBAP sales orders.
    let mut s4_orders: Vec<S4SalesOrderView<'_>> = Vec::new();
    let mut s4_by_vbeln: BTreeMap<String, usize> = BTreeMap::new();
    let mut s4_by_bstnk: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for s4 in &snapshot.s4_extracts {
        let mut lines_by_vbeln: BTreeMap<&str, Vec<&crate::s4::VbapRow>> = BTreeMap::new();
        for l in &s4.vbap {
            lines_by_vbeln.entry(l.vbeln.trim()).or_default().push(l);
        }
        for hdr in &s4.vbak {
            let vbeln = hdr.vbeln.trim().to_string();
            let company = s4.resolve_company_for_plant(&hdr.vkorg);
            let lines = lines_by_vbeln
                .get(hdr.vbeln.trim())
                .cloned()
                .unwrap_or_default();

            let target_b1 = s4
                .customer_to_entity
                .get(hdr.kunnr.trim())
                .map(|c| normalize_company_code(c.as_str()))
                .filter(|c| b1_company_set.contains(c))
                .or_else(|| {
                    let norm = normalize_company_code(&hdr.kunnr);
                    if b1_company_set.contains(&norm) {
                        Some(norm)
                    } else {
                        // Also recognize patterns like "IC-MX01" or "CUST-MX-01"
                        b1_company_set
                            .iter()
                            .find(|b| norm.as_str().ends_with(b.as_str()))
                            .cloned()
                    }
                });

            let idx = s4_orders.len();
            s4_by_vbeln.insert(vbeln, idx);
            let bstnk = hdr.bstnk.trim();
            if !bstnk.is_empty() {
                s4_by_bstnk.entry(bstnk.to_string()).or_default().push(idx);
            }
            for l in &lines {
                let lb = l.bstnk.trim();
                if !lb.is_empty() && lb != bstnk {
                    s4_by_bstnk.entry(lb.to_string()).or_default().push(idx);
                }
            }
            s4_orders.push(S4SalesOrderView {
                company,
                header: hdr,
                lines,
                target_b1_entity: target_b1,
            });
        }
    }

    let mut matched_s4_indices: BTreeSet<usize> = BTreeSet::new();

    for b1 in &snapshot.b1_extracts {
        let ocrd_map: BTreeMap<&str, &crate::b1::OcrdRow> = b1
            .ocrd
            .iter()
            .map(|r| (r.card_code.trim(), r))
            .collect();
        let sku_to_corp = build_b1_sku_to_corp(b1);

        let mut por_lines_by_entry: BTreeMap<u64, Vec<&crate::b1::Por1Row>> = BTreeMap::new();
        for l in &b1.por1 {
            por_lines_by_entry.entry(l.doc_entry).or_default().push(l);
        }

        for po in &b1.opor {
            let bp = ocrd_map.get(po.card_code.trim()).copied();
            let ic_entity = bp
                .and_then(|r| r.intercompany_entity())
                .map(normalize_company_code);
            let num_at_card = po.num_at_card.trim();
            let doc_num = po.doc_num.trim();

            // Determine whether this OPOR is an intercompany PO.
            let matched_idx = if !num_at_card.is_empty()
                && let Some(&idx) = s4_by_vbeln.get(num_at_card)
            {
                Some(idx)
            } else if let Some(indices) = s4_by_bstnk.get(doc_num) {
                indices
                    .iter()
                    .copied()
                    .find(|&i| {
                        ic_entity
                            .as_ref()
                            .is_none_or(|e| &s4_orders[i].company == e)
                    })
                    .or_else(|| indices.first().copied())
            } else if !num_at_card.is_empty()
                && let Some(indices) = s4_by_bstnk.get(num_at_card)
            {
                indices.first().copied()
            } else {
                None
            };

            let Some(counterparty) = ic_entity.or_else(|| matched_idx.map(|i| s4_orders[i].company.clone())) else {
                continue; // Regular third-party vendor PO, not intercompany.
            };

            let Some(s4_idx) = matched_idx else {
                anomalies.push(ShadowAnomaly {
                    code: "IC-MISSING-COUNTERPARTY".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::IntercompanyRekeyBreak,
                    entities: vec![b1.company_code.clone(), counterparty.clone()],
                    record_id: format!("OPOR:{}:{doc_num}", b1.company_code),
                    description: format!(
                        "Intercompany B1 PO '{doc_num}' (NumAtCard='{num_at_card}') in {} to sister entity {} has no matching S/4 VBAK sales order",
                        b1.company_code, counterparty
                    ),
                    remediation: format!(
                        "Create or link the counterparty S/4 intercompany sales order in {counterparty} referencing BSTNK='{doc_num}', or replace manual re-keying with BOMCAD STO"
                    ),
                    rescue_plan: None,
                });
                continue;
            };

            matched_s4_indices.insert(s4_idx);
            let s4_so = &s4_orders[s4_idx];
            let pair_entities = vec![b1.company_code.clone(), s4_so.company.clone()];
            let pair_id = format!(
                "IC:{}:OPOR:{doc_num}<->{}:VBAK:{}",
                b1.company_code,
                s4_so.company,
                s4_so.header.vbeln.trim()
            );

            // 4a. Currency mismatch
            let b1_ccy = Currency::new(&po.doc_cur).ok();
            let s4_ccy = Currency::new(&s4_so.header.waerk).ok();
            let ccy_mismatch = !po
                .doc_cur
                .trim()
                .eq_ignore_ascii_case(s4_so.header.waerk.trim());
            if ccy_mismatch {
                anomalies.push(ShadowAnomaly {
                    code: "IC-CURRENCY-MISMATCH".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::IntercompanyRekeyBreak,
                    entities: pair_entities.clone(),
                    record_id: pair_id.clone(),
                    description: format!(
                        "Intercompany currency mismatch: B1 PO '{doc_num}' ({}) is in '{}' while S/4 SO '{}' ({}) is in '{}'",
                        b1.company_code,
                        po.doc_cur,
                        s4_so.header.vbeln,
                        s4_so.company,
                        s4_so.header.waerk
                    ),
                    remediation: format!(
                        "Align intercompany document currency between {} OPOR '{doc_num}' and {} VBAK '{}'",
                        b1.company_code, s4_so.company, s4_so.header.vbeln
                    ),
                    rescue_plan: None,
                });
            }

            // 4b. Date mismatch
            if let Some(audat) = s4_so.header.audat {
                let diff_days = (po.doc_date - audat).num_days().abs();
                if diff_days > snapshot.config.date_tolerance_days {
                    anomalies.push(ShadowAnomaly {
                        code: "IC-DATE-MISMATCH".into(),
                        severity: AnomalySeverity::Warning,
                        category: AnomalyCategory::IntercompanyRekeyBreak,
                        entities: pair_entities.clone(),
                        record_id: pair_id.clone(),
                        description: format!(
                            "Intercompany document date drift of {diff_days} days: B1 PO '{doc_num}' DocDate={} vs S/4 SO '{}' AUDAT={}",
                            po.doc_date, s4_so.header.vbeln, audat
                        ),
                        remediation: "Reconcile intercompany order posting/delivery dates to avoid period-end cutoff elimination breaks".into(),
                        rescue_plan: None,
                    });
                }
            }
            if let (Some(po_due), Some(so_due)) = (po.doc_due_date, s4_so.header.vdatu) {
                let diff_days = (po_due - so_due).num_days().abs();
                if diff_days > snapshot.config.date_tolerance_days {
                    anomalies.push(ShadowAnomaly {
                        code: "IC-DATE-MISMATCH".into(),
                        severity: AnomalySeverity::Warning,
                        category: AnomalyCategory::IntercompanyRekeyBreak,
                        entities: pair_entities.clone(),
                        record_id: format!("{pair_id}:DUE"),
                        description: format!(
                            "Intercompany requested delivery date drift of {diff_days} days: B1 PO '{doc_num}' DocDueDate={po_due} vs S/4 SO '{}' VDATU={so_due}",
                            s4_so.header.vbeln
                        ),
                        remediation: "Synchronize promised delivery dates across intercompany PO and SO".into(),
                        rescue_plan: None,
                    });
                }
            }

            // 4c. Aggregate POR1 & VBAP by canonical PartId and check lines, qty, transfer price
            let mut b1_by_part: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
            let mut ic_overflow_parts: BTreeSet<String> = BTreeSet::new();
            for line in por_lines_by_entry.get(&po.doc_entry).into_iter().flatten() {
                let local = line.item_code.trim().to_string();
                let canon = sku_to_corp.get(&local).cloned().unwrap_or(local);
                let e = b1_by_part
                    .entry(canon.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                match e.0.checked_add(line.quantity) {
                    Some(q) => e.0 = q,
                    None => {
                        ic_overflow_parts.insert(canon.clone());
                        e.0 = e.0.saturating_add(line.quantity);
                    }
                }
                match line
                    .quantity
                    .checked_mul(line.price)
                    .and_then(|ext| e.1.checked_add(ext))
                {
                    Some(v) => e.1 = v,
                    None => {
                        ic_overflow_parts.insert(canon);
                        e.1 = e.1.saturating_add(line.quantity.saturating_mul(line.price));
                    }
                }
            }

            let mut s4_by_part: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
            for line in &s4_so.lines {
                let canon = line.matnr.trim().to_string();
                let e = s4_by_part
                    .entry(canon.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                match e.0.checked_add(line.kwmeng) {
                    Some(q) => e.0 = q,
                    None => {
                        ic_overflow_parts.insert(canon.clone());
                        e.0 = e.0.saturating_add(line.kwmeng);
                    }
                }
                match e.1.checked_add(line.netwr) {
                    Some(v) => e.1 = v,
                    None => {
                        ic_overflow_parts.insert(canon);
                        e.1 = e.1.saturating_add(line.netwr);
                    }
                }
            }

            let all_parts: BTreeSet<&String> =
                b1_by_part.keys().chain(s4_by_part.keys()).collect();
            for part in all_parts {
                if ic_overflow_parts.contains(part.as_str()) {
                    anomalies.push(ShadowAnomaly {
                        code: "IC-PRICE-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::IntercompanyRekeyBreak,
                        entities: pair_entities.clone(),
                        record_id: format!("{pair_id}:{part}:PRICE_OVERFLOW"),
                        description: format!(
                            "Intercompany line quantity/extended amount arithmetic overflow on '{part}' between B1 PO '{doc_num}' and S/4 SO '{}'",
                            s4_so.header.vbeln
                        ),
                        remediation: format!(
                            "Correct corrupt quantity or price on '{part}' in {} OPOR '{doc_num}' / {} VBAK '{}'",
                            b1.company_code, s4_so.company, s4_so.header.vbeln
                        ),
                        rescue_plan: None,
                    });
                    continue;
                }
                match (b1_by_part.get(part), s4_by_part.get(part)) {
                    (Some((b1_qty, _)), None) => {
                        anomalies.push(ShadowAnomaly {
                            code: "IC-LINE-MISMATCH".into(),
                            severity: AnomalySeverity::Error,
                            category: AnomalyCategory::IntercompanyRekeyBreak,
                            entities: pair_entities.clone(),
                            record_id: format!("{pair_id}:{part}"),
                            description: format!(
                                "Intercompany line '{part}' (qty {b1_qty}) on B1 PO '{doc_num}' is missing from S/4 SO '{}'",
                                s4_so.header.vbeln
                            ),
                            remediation: format!(
                                "Add line '{part}' to S/4 SO '{}' or remove erroneous line from B1 PO '{doc_num}'",
                                s4_so.header.vbeln
                            ),
                            rescue_plan: None,
                        });
                    }
                    (None, Some((s4_qty, _))) => {
                        anomalies.push(ShadowAnomaly {
                            code: "IC-LINE-MISMATCH".into(),
                            severity: AnomalySeverity::Error,
                            category: AnomalyCategory::IntercompanyRekeyBreak,
                            entities: pair_entities.clone(),
                            record_id: format!("{pair_id}:{part}"),
                            description: format!(
                                "Intercompany line '{part}' (qty {s4_qty}) on S/4 SO '{}' is missing from B1 PO '{doc_num}'",
                                s4_so.header.vbeln
                            ),
                            remediation: format!(
                                "Add line '{part}' to B1 PO '{doc_num}' to match S/4 SO '{}'",
                                s4_so.header.vbeln
                            ),
                            rescue_plan: None,
                        });
                    }
                    (Some((b1_qty, b1_ext)), Some((s4_qty, s4_ext))) => {
                        let qty_mismatch = b1_qty
                            .checked_sub(*s4_qty)
                            .map(|d| d.abs() > snapshot.config.qty_tolerance)
                            .unwrap_or(true);
                        if qty_mismatch {
                            anomalies.push(ShadowAnomaly {
                                code: "IC-QTY-MISMATCH".into(),
                                severity: AnomalySeverity::Error,
                                category: AnomalyCategory::IntercompanyRekeyBreak,
                                entities: pair_entities.clone(),
                                record_id: format!("{pair_id}:{part}:QTY"),
                                description: format!(
                                    "Intercompany re-keyed quantity mismatch on '{part}': B1 PO '{doc_num}' qty={b1_qty} vs S/4 SO '{}' qty={s4_qty}",
                                    s4_so.header.vbeln
                                ),
                                remediation: format!(
                                    "Amend B1 PO '{doc_num}' or S/4 SO '{}' so quantity for '{part}' matches exactly",
                                    s4_so.header.vbeln
                                ),
                                rescue_plan: None,
                            });
                        }

                        let b1_unit_price = if b1_qty.is_zero() {
                            Some(Decimal::ZERO)
                        } else {
                            b1_ext.checked_div(*b1_qty).map(|v| v.round_dp(4))
                        };
                        let s4_unit_price = if s4_qty.is_zero() {
                            Some(Decimal::ZERO)
                        } else {
                            s4_ext.checked_div(*s4_qty).map(|v| v.round_dp(4))
                        };
                        let (Some(b1_unit_price), Some(s4_unit_price)) =
                            (b1_unit_price, s4_unit_price)
                        else {
                            anomalies.push(ShadowAnomaly {
                                code: "IC-PRICE-OVERFLOW".into(),
                                severity: AnomalySeverity::Critical,
                                category: AnomalyCategory::IntercompanyRekeyBreak,
                                entities: pair_entities.clone(),
                                record_id: format!("{pair_id}:{part}:PRICE_OVERFLOW"),
                                description: format!(
                                    "Intercompany unit price division overflow on '{part}' between B1 PO '{doc_num}' ({b1_ext}/{b1_qty}) and S/4 SO '{}' ({s4_ext}/{s4_qty})",
                                    s4_so.header.vbeln
                                ),
                                remediation: format!(
                                    "Correct corrupt quantity or extended amount on '{part}' in {} OPOR '{doc_num}' / {} VBAK '{}'",
                                    b1.company_code, s4_so.company, s4_so.header.vbeln
                                ),
                                rescue_plan: None,
                            });
                            continue;
                        };

                        let comparable_b1_unit = match (b1_ccy, s4_ccy) {
                            (Some(bc), Some(sc)) if bc == sc => Some(b1_unit_price),
                            (Some(bc), Some(sc)) => convert_amount_to_currency(
                                b1_unit_price,
                                bc,
                                sc,
                                po.doc_date,
                                &snapshot.fx_table,
                            ),
                            _ => None,
                        };

                        if let Some(b1_in_s4_ccy) = comparable_b1_unit
                            && b1_in_s4_ccy
                                .checked_sub(s4_unit_price)
                                .map(|d| d.abs() > snapshot.config.price_tolerance)
                                .unwrap_or(true)
                        {
                            anomalies.push(ShadowAnomaly {
                                code: "IC-PRICE-MISMATCH".into(),
                                severity: AnomalySeverity::Critical,
                                category: AnomalyCategory::IntercompanyRekeyBreak,
                                entities: pair_entities.clone(),
                                record_id: format!("{pair_id}:{part}:PRICE"),
                                description: format!(
                                    "Intercompany transfer price mismatch on '{part}': B1 PO '{doc_num}' unit price = {b1_unit_price} {} (equiv {b1_in_s4_ccy} {}) vs S/4 SO '{}' unit price = {s4_unit_price} {}",
                                    po.doc_cur,
                                    s4_so.header.waerk,
                                    s4_so.header.vbeln,
                                    s4_so.header.waerk
                                ),
                                remediation: format!(
                                    "Reconcile intercompany transfer price for '{part}' between {} OPOR '{doc_num}' and {} VBAK '{}' to prevent IAS 21 / intercompany elimination residuals",
                                    b1.company_code, s4_so.company, s4_so.header.vbeln
                                ),
                                rescue_plan: None,
                            });
                        }
                    }
                    (None, None) => {}
                }
            }
        }
    }

    // Check for S/4 intercompany sales orders targeting a B1 entity that have NO B1 OPOR.
    for (idx, s4_so) in s4_orders.iter().enumerate() {
        if matched_s4_indices.contains(&idx) {
            continue;
        }
        if let Some(target_b1) = &s4_so.target_b1_entity {
            anomalies.push(ShadowAnomaly {
                code: "IC-MISSING-COUNTERPARTY".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::IntercompanyRekeyBreak,
                entities: vec![s4_so.company.clone(), target_b1.clone()],
                record_id: format!("VBAK:{}:{}", s4_so.company, s4_so.header.vbeln.trim()),
                description: format!(
                    "S/4 intercompany sales order '{}' in {} targeting regional entity {} (BSTNK='{}') has no matching B1 OPOR purchase order",
                    s4_so.header.vbeln, s4_so.company, target_b1, s4_so.header.bstnk
                ),
                remediation: format!(
                    "Create the counterparty B1 OPOR in {target_b1} referencing '{}' or cancel the orphaned S/4 intercompany order",
                    s4_so.header.vbeln
                ),
                rescue_plan: None,
            });
        }
    }
}

// ============================================================================
// Detector 5: GR/IR & Inventory-to-GL Breaks
// ============================================================================

fn audit_grir_and_inventory_gl_breaks(
    snapshot: &SapLandscapeSnapshot,
    anomalies: &mut Vec<ShadowAnomaly>,
) {
    let cfg = &snapshot.config;

    // ---- 5A. S/4HANA Checks ----
    for s4 in &snapshot.s4_extracts {
        // 5A.1 Unbalanced ACDOCA documents
        let mut acdoca_by_doc: BTreeMap<(CompanyCode, String), Decimal> = BTreeMap::new();
        let mut acdoca_inv_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut acdoca_grir_credits_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut acdoca_grir_debits_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut companies_with_acdoca: BTreeSet<CompanyCode> = BTreeSet::new();

        let mut acdoca_doc_overflows: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
        let mut acdoca_co_overflows: BTreeSet<CompanyCode> = BTreeSet::new();

        for row in &s4.acdoca {
            let co = normalize_company_code(&row.rbukrs);
            let belnr = row.belnr.trim().to_string();
            companies_with_acdoca.insert(co.clone());
            let doc_entry = acdoca_by_doc
                .entry((co.clone(), belnr.clone()))
                .or_insert(Decimal::ZERO);
            match doc_entry.checked_add(row.hsl) {
                Some(sum) => *doc_entry = sum,
                None => {
                    *doc_entry = doc_entry.saturating_add(row.hsl);
                    acdoca_doc_overflows.insert((co.clone(), belnr));
                }
            }

            let mapped_acct = s4.map_account(&row.racct);
            if cfg.inventory_accounts.contains(&mapped_acct) {
                let inv_entry = acdoca_inv_by_co.entry(co.clone()).or_insert(Decimal::ZERO);
                match inv_entry.checked_add(row.hsl) {
                    Some(sum) => *inv_entry = sum,
                    None => {
                        *inv_entry = inv_entry.saturating_add(row.hsl);
                        acdoca_co_overflows.insert(co.clone());
                    }
                }
            }
            if cfg.gr_ir_accounts.contains(&mapped_acct) {
                if row.hsl < Decimal::ZERO {
                    let abs_hsl = row.hsl.abs();
                    let cr_entry = acdoca_grir_credits_by_co
                        .entry(co.clone())
                        .or_insert(Decimal::ZERO);
                    match cr_entry.checked_add(abs_hsl) {
                        Some(sum) => *cr_entry = sum,
                        None => {
                            *cr_entry = cr_entry.saturating_add(abs_hsl);
                            acdoca_co_overflows.insert(co.clone());
                        }
                    }
                } else if row.hsl > Decimal::ZERO {
                    let dr_entry = acdoca_grir_debits_by_co
                        .entry(co.clone())
                        .or_insert(Decimal::ZERO);
                    match dr_entry.checked_add(row.hsl) {
                        Some(sum) => *dr_entry = sum,
                        None => {
                            *dr_entry = dr_entry.saturating_add(row.hsl);
                            acdoca_co_overflows.insert(co.clone());
                        }
                    }
                }
            }
        }

        for (co, belnr) in &acdoca_doc_overflows {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![co.clone()],
                record_id: format!("ACDOCA-OVF:{co}:{belnr}"),
                description: format!(
                    "S/4 ACDOCA journal document '{belnr}' in {co} overflowed Decimal arithmetic during balance summation"
                ),
                remediation: format!(
                    "Audit corrupt HSL line amounts in ACDOCA document '{belnr}' for {co}"
                ),
                rescue_plan: None,
            });
        }
        for co in &acdoca_co_overflows {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![co.clone()],
                record_id: format!("ACDOCA-CO-OVF:{co}"),
                description: format!(
                    "S/4 ACDOCA inventory or GR/IR account summation overflowed Decimal arithmetic in {co}"
                ),
                remediation: format!(
                    "Audit extreme HSL amounts on inventory/GR-IR accounts in {co}"
                ),
                rescue_plan: None,
            });
        }

        for ((co, belnr), net) in &acdoca_by_doc {
            if acdoca_doc_overflows.contains(&(co.clone(), belnr.clone())) {
                continue;
            }
            if net.abs() > cfg.valuation_tolerance {
                anomalies.push(ShadowAnomaly {
                    code: "GL-UNBALANCED-DOC".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("ACDOCA:{co}:{belnr}"),
                    description: format!(
                        "S/4 ACDOCA journal document '{belnr}' in {co} is out of balance by {net} in functional currency"
                    ),
                    remediation: format!(
                        "Quarantine and reconcile incomplete ACDOCA extract for document '{belnr}' in {co}"
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 5A.2 MB51 cumulative movements vs MARD stock balances
        let mut mb51_qty: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
        let mut mb51_plants: BTreeSet<String> = BTreeSet::new();
        let mut mb51_unit_cost_accum: BTreeMap<(String, String), (Decimal, Decimal)> =
            BTreeMap::new();
        let mut mb51_mat_cost_accum: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
        let mut mb51_po_gr_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();

        let mut mb51_overflow_reported: BTreeSet<String> = BTreeSet::new();
        for m in &s4.mb51 {
            let werks = m.werks.trim().to_string();
            let lgort = m.lgort.trim().to_string();
            let matnr = m.matnr.trim().to_string();
            let co = s4.resolve_company_for_plant(&werks);
            let func_ccy = s4.functional_currency(&co);
            let row_ccy = Currency::new(&m.waers).unwrap_or(func_ccy);

            mb51_plants.insert(werks.clone());
            let qty_entry = mb51_qty
                .entry((werks.clone(), lgort, matnr.clone()))
                .or_insert(Decimal::ZERO);
            let signed_q = m.signed_qty();
            match qty_entry.checked_add(signed_q) {
                Some(sum) => *qty_entry = sum,
                None => {
                    *qty_entry = qty_entry.saturating_add(signed_q);
                    let ovf_key = format!("MB51-OVF:{werks}:{matnr}");
                    if mb51_overflow_reported.insert(ovf_key.clone()) {
                        anomalies.push(ShadowAnomaly {
                            code: "INV-VALUATION-OVERFLOW".into(),
                            severity: AnomalySeverity::Critical,
                            category: AnomalyCategory::GrIrAndInventoryGlBreak,
                            entities: vec![co.clone()],
                            record_id: ovf_key,
                            description: format!(
                                "S/4 MB51 cumulative quantity/value arithmetic overflow for '{matnr}' in '{werks}'"
                            ),
                            remediation: format!(
                                "Verify MB51 MENGE/DMBTR fields for '{matnr}' in '{werks}'"
                            ),
                            rescue_plan: None,
                        });
                    }
                }
            }

            let amt_func = convert_amount_to_currency(
                m.dmbtr.abs(),
                row_ccy,
                func_ccy,
                m.budat,
                &snapshot.fx_table,
            )
            .unwrap_or_else(|| m.dmbtr.abs());
            let qty_abs = m.menge.abs();
            if qty_abs > Decimal::ZERO && amt_func > Decimal::ZERO {
                let e = mb51_unit_cost_accum
                    .entry((werks.clone(), matnr.clone()))
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                if let (Some(v_sum), Some(q_sum)) = (e.0.checked_add(amt_func), e.1.checked_add(qty_abs)) {
                    e.0 = v_sum;
                    e.1 = q_sum;
                } else {
                    e.0 = e.0.saturating_add(amt_func);
                    e.1 = e.1.saturating_add(qty_abs);
                    let ovf_key = format!("MB51-OVF:{werks}:{matnr}");
                    if mb51_overflow_reported.insert(ovf_key.clone()) {
                        anomalies.push(ShadowAnomaly {
                            code: "INV-VALUATION-OVERFLOW".into(),
                            severity: AnomalySeverity::Critical,
                            category: AnomalyCategory::GrIrAndInventoryGlBreak,
                            entities: vec![co.clone()],
                            record_id: ovf_key,
                            description: format!(
                                "S/4 MB51 cumulative quantity/value arithmetic overflow for '{matnr}' in '{werks}'"
                            ),
                            remediation: format!(
                                "Verify MB51 MENGE/DMBTR fields for '{matnr}' in '{werks}'"
                            ),
                            rescue_plan: None,
                        });
                    }
                }

                let g = mb51_mat_cost_accum
                    .entry(matnr.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                g.0 = g.0.saturating_add(amt_func);
                g.1 = g.1.saturating_add(qty_abs);
            }

            if m.is_po_gr_movement() {
                let signed_func = if m.direction_sign() < 0 {
                    -amt_func
                } else {
                    amt_func
                };
                let po_gr_entry = mb51_po_gr_by_co.entry(co).or_insert(Decimal::ZERO);
                *po_gr_entry = po_gr_entry.saturating_add(signed_func);
            }
        }

        let mut mard_qty: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
        for m in &s4.mard {
            let key = (
                m.werks.trim().to_string(),
                m.lgort.trim().to_string(),
                m.matnr.trim().to_string(),
            );
            let entry = mard_qty.entry(key.clone()).or_insert(Decimal::ZERO);
            match m.checked_total_stock().ok().and_then(|t| entry.checked_add(t)) {
                Some(sum) => *entry = sum,
                None => {
                    *entry = entry.saturating_add(m.total_stock());
                    let co = s4.resolve_company_for_plant(&key.0);
                    let ovf_key = format!("MARD-QTY-OVF:{}:{}", key.0, key.2);
                    if mb51_overflow_reported.insert(ovf_key.clone()) {
                        anomalies.push(ShadowAnomaly {
                            code: "INV-VALUATION-OVERFLOW".into(),
                            severity: AnomalySeverity::Critical,
                            category: AnomalyCategory::GrIrAndInventoryGlBreak,
                            entities: vec![co],
                            record_id: ovf_key,
                            description: format!(
                                "S/4 MARD stock quantity sum overflow for '{}' in '{}'",
                                key.2, key.0
                            ),
                            remediation: format!(
                                "Verify MARD LABST/INSME/SPEME quantities for '{}' in '{}'",
                                key.2, key.0
                            ),
                            rescue_plan: None,
                        });
                    }
                }
            }
        }

        let mut keys_to_check: BTreeSet<(String, String, String)> =
            mb51_qty.keys().cloned().collect();
        for k in mard_qty.keys() {
            if mb51_plants.contains(&k.0) {
                keys_to_check.insert(k.clone());
            }
        }

        for key in keys_to_check {
            let net_mov = mb51_qty.get(&key).copied().unwrap_or(Decimal::ZERO);
            let bal = mard_qty.get(&key).copied().unwrap_or(Decimal::ZERO);
            let delta = bal.saturating_sub(net_mov);
            if delta.abs() > cfg.qty_tolerance {
                let co = s4.resolve_company_for_plant(&key.0);
                anomalies.push(ShadowAnomaly {
                    code: "INV-MOVEMENT-BALANCE-BREAK".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co],
                    record_id: format!("MB51-MARD:{}:{}:{}", key.0, key.1, key.2),
                    description: format!(
                        "S/4 MB51 cumulative net movement ({net_mov}) disagrees with MARD balance ({bal}) for '{}' at {}/{} (delta={delta})",
                        key.2, key.0, key.1
                    ),
                    remediation: format!(
                        "Reconcile missing/unposted material documents or run physical cycle-count adjustment (701/702) for '{}' at {}/{}",
                        key.2, key.0, key.1
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 5A.3 S/4 Inventory Subledger Valuation vs ACDOCA Inventory GL Balance
        let mut ekpo_price_by_mat: BTreeMap<String, (Decimal, Currency)> = BTreeMap::new();
        let ekko_map: BTreeMap<&str, &crate::s4::EkkoRow> =
            s4.ekko.iter().map(|h| (h.ebeln.trim(), h)).collect();
        for line in &s4.ekpo {
            if line.netpr > Decimal::ZERO {
                let ccy = ekko_map
                    .get(line.ebeln.trim())
                    .and_then(|h| Currency::new(&h.waers).ok())
                    .unwrap_or(Currency::USD);
                ekpo_price_by_mat
                    .entry(line.matnr.trim().to_string())
                    .or_insert((line.netpr, ccy));
            }
        }

        let mut mbew_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut companies_with_mbew: BTreeSet<CompanyCode> = BTreeSet::new();
        for mbew in &s4.mbew {
            let co = s4.resolve_company_for_plant(&mbew.bwkey);
            companies_with_mbew.insert(co.clone());
            let val = if !mbew.salk3.is_zero() {
                Some(mbew.salk3)
            } else {
                mbew.checked_effective_unit_price()
                    .ok()
                    .and_then(|unit_p| mbew.lbkum.checked_mul(unit_p))
            };
            match val.and_then(|v| {
                mbew_by_co
                    .get(&co)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
                    .checked_add(v)
            }) {
                Some(sum) => {
                    mbew_by_co.insert(co, sum);
                }
                None => {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-VALUATION-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("MBEW-OVF:{}:{}", mbew.bwkey, mbew.matnr),
                        description: format!(
                            "S/4 MBEW valuation arithmetic overflow for '{}' in '{}'",
                            mbew.matnr, mbew.bwkey
                        ),
                        remediation: format!(
                            "Verify MBEW STPRS/VERPR/PEINH/LBKUM fields for '{}' in '{}' before GL reconciliation",
                            mbew.matnr, mbew.bwkey
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        let mut subledger_inv_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        for ((werks, _lgort, matnr), qty) in &mard_qty {
            let co = s4.resolve_company_for_plant(werks);
            if companies_with_mbew.contains(&co) {
                continue;
            }
            let func_ccy = s4.functional_currency(&co);
            let unit_cost_opt = if let Some((val, q)) =
                mb51_unit_cost_accum.get(&(werks.clone(), matnr.clone()))
                && *q > Decimal::ZERO
            {
                val.checked_div(*q)
            } else if let Some((val, q)) = mb51_mat_cost_accum.get(matnr)
                && *q > Decimal::ZERO
            {
                val.checked_div(*q)
            } else if let Some((netpr, po_ccy)) = ekpo_price_by_mat.get(matnr) {
                Some(
                    convert_amount_to_currency(
                        *netpr,
                        *po_ccy,
                        func_ccy,
                        snapshot.as_of_date,
                        &snapshot.fx_table,
                    )
                    .unwrap_or(*netpr),
                )
            } else {
                Some(Decimal::ZERO)
            };
            let line_val_opt = unit_cost_opt
                .and_then(|uc| qty.checked_mul(uc))
                .map(|v| v.round_dp(func_ccy.minor_units()));
            match line_val_opt.and_then(|v| {
                subledger_inv_by_co
                    .get(&co)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
                    .checked_add(v)
            }) {
                Some(sum) => {
                    subledger_inv_by_co.insert(co, sum);
                }
                None => {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-VALUATION-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("MARD-OVF:{werks}:{matnr}"),
                        description: format!(
                            "S/4 MARD/MB51 subledger valuation overflow for '{matnr}' in '{werks}'"
                        ),
                        remediation: format!(
                            "Verify MB51/MARD amounts and quantities for '{matnr}' in '{werks}' before GL reconciliation"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }
        for (co, val) in mbew_by_co {
            subledger_inv_by_co.insert(co, val);
        }

        for co in &companies_with_acdoca {
            let subledger_val = subledger_inv_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let gl_val = acdoca_inv_by_co.get(co).copied().unwrap_or(Decimal::ZERO);
            let has_stock_subledger = subledger_inv_by_co.contains_key(co);
            let variance = subledger_val.saturating_sub(gl_val);
            if has_stock_subledger && variance.abs() > cfg.valuation_tolerance {
                let func_ccy = s4.functional_currency(co);
                anomalies.push(ShadowAnomaly {
                    code: "INV-SUBLEDGER-GL-BREAK".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("INV-GL:{co}"),
                    description: format!(
                        "S/4 inventory subledger valuation ({subledger_val} {func_ccy}) disagrees with ACDOCA inventory GL accounts 1300-1390 ({gl_val} {func_ccy}) in {co} (variance={variance})"
                    ),
                    remediation: format!(
                        "Investigate direct manual FI postings to 1300-1390 or unvalued MM documents in {co} and post correcting journal/revaluation"
                    ),
                    rescue_plan: None,
                });
            }

            // 5A.4 GR/IR Clearing (2110) Checks
            let grir_credits = acdoca_grir_credits_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let grir_debits = acdoca_grir_debits_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_grir_liability = grir_credits.saturating_sub(grir_debits);
            let func_ccy = s4.functional_currency(co);

            if net_grir_liability < -cfg.valuation_tolerance {
                anomalies.push(ShadowAnomaly {
                    code: "INV-GRIR-BREAK".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("GRIR:{co}:2110"),
                    description: format!(
                        "S/4 GR/IR clearing account 2110 in {co} carries an abnormal net DEBIT balance of {} {func_ccy} (IR debits={grir_debits} exceed GR credits={grir_credits})",
                        net_grir_liability.abs()
                    ),
                    remediation: format!(
                        "Run MR11 GR/IR clearing reconciliation in {co} to locate invoices posted without goods receipts"
                    ),
                    rescue_plan: None,
                });
            }

            if let Some(&mb51_po_gr) = mb51_po_gr_by_co.get(co)
                && mb51_po_gr > Decimal::ZERO
                && mb51_po_gr.saturating_sub(grir_credits).abs() > cfg.valuation_tolerance
            {
                let diff = mb51_po_gr.saturating_sub(grir_credits);
                anomalies.push(ShadowAnomaly {
                    code: "INV-GRIR-BREAK".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("GRIR-MB51:{co}:2110"),
                    description: format!(
                        "S/4 MB51 PO Goods Receipts ({mb51_po_gr} {func_ccy}) disagree with ACDOCA GR/IR 2110 credits ({grir_credits} {func_ccy}) in {co} (diff={diff})"
                    ),
                    remediation: format!(
                        "Reconcile unposted GR/IR accruals in {co} between MB51 (101/102) and ACDOCA account 2110"
                    ),
                    rescue_plan: None,
                });
            }
        }
    }

    // ---- 5B. SAP Business One Checks ----
    for b1 in &snapshot.b1_extracts {
        // 5B.1 Unbalanced OJDT/JDT1 transactions
        let mut jdt_balance_by_trans: BTreeMap<u64, (Decimal, Decimal)> = BTreeMap::new();
        let mut b1_jdt_overflows: BTreeSet<u64> = BTreeSet::new();
        let mut b1_gl_inv = Decimal::ZERO;
        let mut b1_grir_debit = Decimal::ZERO;
        let mut b1_grir_credit = Decimal::ZERO;
        let mut b1_gl_overflow = false;

        for line in &b1.jdt1 {
            let e = jdt_balance_by_trans
                .entry(line.trans_id)
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            match (e.0.checked_add(line.debit), e.1.checked_add(line.credit)) {
                (Some(d), Some(c)) => {
                    e.0 = d;
                    e.1 = c;
                }
                _ => {
                    e.0 = e.0.saturating_add(line.debit);
                    e.1 = e.1.saturating_add(line.credit);
                    b1_jdt_overflows.insert(line.trans_id);
                }
            }

            let mapped = b1.map_account(&line.account);
            if cfg.inventory_accounts.contains(&mapped) {
                match line
                    .debit
                    .checked_sub(line.credit)
                    .and_then(|net| b1_gl_inv.checked_add(net))
                {
                    Some(v) => b1_gl_inv = v,
                    None => {
                        b1_gl_inv = b1_gl_inv.saturating_add(line.debit.saturating_sub(line.credit));
                        b1_gl_overflow = true;
                    }
                }
            }
            if cfg.gr_ir_accounts.contains(&mapped) {
                match (
                    b1_grir_debit.checked_add(line.debit),
                    b1_grir_credit.checked_add(line.credit),
                ) {
                    (Some(d), Some(c)) => {
                        b1_grir_debit = d;
                        b1_grir_credit = c;
                    }
                    _ => {
                        b1_grir_debit = b1_grir_debit.saturating_add(line.debit);
                        b1_grir_credit = b1_grir_credit.saturating_add(line.credit);
                        b1_gl_overflow = true;
                    }
                }
            }
        }

        for trans_id in &b1_jdt_overflows {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1.company_code.clone()],
                record_id: format!("OJDT-OVF:{}:{trans_id}", b1.company_code),
                description: format!(
                    "B1 journal entry TransId={trans_id} in {} overflowed Decimal arithmetic during balance summation",
                    b1.company_code
                ),
                remediation: format!(
                    "Audit corrupt Debit/Credit line amounts on B1 JDT1 TransId={trans_id} in {}",
                    b1.company_code
                ),
                rescue_plan: None,
            });
        }
        if b1_gl_overflow {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1.company_code.clone()],
                record_id: format!("OJDT-CO-OVF:{}", b1.company_code),
                description: format!(
                    "B1 OJDT/JDT1 inventory or GR/IR summation overflowed Decimal arithmetic in {}",
                    b1.company_code
                ),
                remediation: format!(
                    "Audit extreme Debit/Credit amounts on inventory/GR-IR accounts in {}",
                    b1.company_code
                ),
                rescue_plan: None,
            });
        }

        for (trans_id, (d, c)) in &jdt_balance_by_trans {
            if b1_jdt_overflows.contains(trans_id) {
                continue;
            }
            if d.saturating_sub(*c).abs() > cfg.valuation_tolerance {
                anomalies.push(ShadowAnomaly {
                    code: "GL-UNBALANCED-DOC".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("OJDT:{}:{trans_id}", b1.company_code),
                    description: format!(
                        "B1 journal entry TransId={trans_id} in {} is out of balance (Debit={d} vs Credit={c})",
                        b1.company_code
                    ),
                    remediation: format!(
                        "Re-export or correct unbalanced B1 OJDT/JDT1 transaction {trans_id} in {}",
                        b1.company_code
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 5B.2 OIGN/OIGE cumulative movements vs OITW balances
        let has_b1_movements = !b1.oign.is_empty() || !b1.oige.is_empty();
        let mut b1_mov_qty: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        for gr in &b1.oign {
            let entry = b1_mov_qty
                .entry((gr.whs_code.trim().to_string(), gr.item_code.trim().to_string()))
                .or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(gr.quantity);
        }
        for gi in &b1.oige {
            let entry = b1_mov_qty
                .entry((gi.whs_code.trim().to_string(), gi.item_code.trim().to_string()))
                .or_insert(Decimal::ZERO);
            *entry = entry.saturating_sub(gi.quantity);
        }

        let mut oitw_qty: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        let mut oitw_qty_by_item: BTreeMap<String, Decimal> = BTreeMap::new();
        let oitm_avg_price: BTreeMap<String, Decimal> = b1
            .oitm
            .iter()
            .map(|r| (r.item_code.trim().to_string(), r.avg_price))
            .collect();

        let mut b1_subledger_val = Decimal::ZERO;
        for w in &b1.oitw {
            let whs = w.whs_code.trim().to_string();
            let item = w.item_code.trim().to_string();
            let q_wh = oitw_qty.entry((whs, item.clone())).or_insert(Decimal::ZERO);
            *q_wh = q_wh.saturating_add(w.on_hand);
            let q_it = oitw_qty_by_item
                .entry(item.clone())
                .or_insert(Decimal::ZERO);
            *q_it = q_it.saturating_add(w.on_hand);

            let unit_price = if w.avg_price > Decimal::ZERO {
                w.avg_price
            } else {
                oitm_avg_price.get(&item).copied().unwrap_or(Decimal::ZERO)
            };
            if let Some(val) = w
                .on_hand
                .checked_mul(unit_price)
                .map(|v| v.round_dp(b1.functional_currency.minor_units()))
                .and_then(|v| b1_subledger_val.checked_add(v))
            {
                b1_subledger_val = val;
            } else {
                anomalies.push(ShadowAnomaly {
                    code: "INV-VALUATION-OVERFLOW".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("OITW-OVF:{}:{item}", b1.company_code),
                    description: format!(
                        "B1 OITW inventory valuation overflow for '{item}' in {}",
                        b1.company_code
                    ),
                    remediation: format!(
                        "Verify OITW OnHand/AvgPrice for '{item}' in {}",
                        b1.company_code
                    ),
                    rescue_plan: None,
                });
            }
        }

        if has_b1_movements {
            let all_wh_items: BTreeSet<(String, String)> = b1_mov_qty
                .keys()
                .chain(oitw_qty.keys())
                .cloned()
                .collect();
            for key in all_wh_items {
                let net_mov = b1_mov_qty.get(&key).copied().unwrap_or(Decimal::ZERO);
                let bal = oitw_qty.get(&key).copied().unwrap_or(Decimal::ZERO);
                let delta = bal.saturating_sub(net_mov);
                if delta.abs() > cfg.qty_tolerance {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-MOVEMENT-BALANCE-BREAK".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![b1.company_code.clone()],
                        record_id: format!("OIGN-OITW:{}:{}:{}", b1.company_code, key.0, key.1),
                        description: format!(
                            "B1 OIGN/OIGE cumulative net movements ({net_mov}) disagree with OITW.OnHand ({bal}) for '{}' in {}/{} (delta={delta})",
                            key.1, b1.company_code, key.0
                        ),
                        remediation: format!(
                            "Audit unrecorded inventory adjustments/deliveries for '{}' in {} warehouse '{}'",
                            key.1, b1.company_code, key.0
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        // 5B.3 OITM.OnHand vs sum(OITW.OnHand)
        if !b1.oitw.is_empty() {
            for item in &b1.oitm {
                let code = item.item_code.trim().to_string();
                let sum_wh = oitw_qty_by_item
                    .get(&code)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                if item.on_hand.saturating_sub(sum_wh).abs() > cfg.qty_tolerance {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-OITM-OITW-BREAK".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![b1.company_code.clone()],
                        record_id: format!("OITM-OITW:{}:{code}", b1.company_code),
                        description: format!(
                            "B1 OITM.OnHand ({}) disagrees with sum of OITW warehouse balances ({sum_wh}) for '{code}' in {}",
                            item.on_hand, b1.company_code
                        ),
                        remediation: format!(
                            "Run SAP B1 Restore Item Balances utility for '{code}' in {}",
                            b1.company_code
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        // 5B.4 B1 Subledger Inventory Valuation vs OJDT/JDT1 Inventory GL
        let b1_inv_variance = b1_subledger_val.saturating_sub(b1_gl_inv);
        if !b1.jdt1.is_empty()
            && !b1.oitw.is_empty()
            && b1_inv_variance.abs() > cfg.valuation_tolerance
        {
            let variance = b1_inv_variance;
            anomalies.push(ShadowAnomaly {
                code: "INV-SUBLEDGER-GL-BREAK".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1.company_code.clone()],
                record_id: format!("INV-GL:{}", b1.company_code),
                description: format!(
                    "B1 inventory subledger valuation ({b1_subledger_val} {}) disagrees with OJDT/JDT1 inventory accounts ({b1_gl_inv} {}) in {} (variance={variance})",
                    b1.functional_currency, b1.functional_currency, b1.company_code
                ),
                remediation: format!(
                    "Run B1 Inventory Audit Report vs Trial Balance in {} to clear manual GL journal postings against inventory accounts",
                    b1.company_code
                ),
                rescue_plan: None,
            });
        }

        // 5B.5 B1 GR/IR Clearing abnormal debit balance
        let b1_over_debited = b1_grir_debit.saturating_sub(b1_grir_credit);
        if b1_over_debited > cfg.valuation_tolerance {
            let over_debited = b1_over_debited;
            anomalies.push(ShadowAnomaly {
                code: "INV-GRIR-BREAK".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1.company_code.clone()],
                record_id: format!("GRIR:{}:2110", b1.company_code),
                description: format!(
                    "B1 GR/IR allocation clearing account 2110 in {} has abnormal net DEBIT balance of {over_debited} {}",
                    b1.company_code, b1.functional_currency
                ),
                remediation: format!(
                    "Reconcile B1 A/P invoices posted ahead of Goods Receipt POs in {}",
                    b1.company_code
                ),
                rescue_plan: None,
            });
        }
    }
}

// ============================================================================
// Detector 6: Blind Regional B1 ATP Gaps
// ============================================================================

#[derive(Debug, Clone)]
struct S4DonorSlot {
    company: CompanyCode,
    plant: PlantId,
    lgort: StorageLocation,
    unit: Unit,
    unrestricted_before: Decimal,
    remaining_qty: Decimal,
    safety_stock: Decimal,
    lead_days: u32,
}

fn audit_blind_regional_atp_gaps(
    snapshot: &SapLandscapeSnapshot,
    anomalies: &mut Vec<ShadowAnomaly>,
    rescue_plans: &mut Vec<RescueTransferPlan>,
) {
    if snapshot.b1_extracts.is_empty() || snapshot.s4_extracts.is_empty() {
        return;
    }

    let mara_index = build_mara_index(snapshot);

    // Index MARC safety stock & planned delivery days by (plant, matnr).
    let mut marc_info: BTreeMap<(String, String), (Decimal, u32)> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for marc in &s4.marc {
            let eisbe = if marc.eisbe < Decimal::ZERO {
                let co = s4.resolve_company_for_plant(marc.werks.trim());
                anomalies.push(ShadowAnomaly {
                    code: "MD-NEGATIVE-SAFETY-STOCK".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DirtyMasterData,
                    entities: vec![co],
                    record_id: format!("MARC:{}:{}", marc.werks.trim(), marc.matnr.trim()),
                    description: format!(
                        "S/4 MARC safety stock EISBE is negative ({}) for '{}' in plant '{}'; clamped to 0",
                        marc.eisbe,
                        marc.matnr.trim(),
                        marc.werks.trim()
                    ),
                    remediation: format!(
                        "Correct MARC.EISBE for '{}' in plant '{}' to a non-negative value",
                        marc.matnr.trim(),
                        marc.werks.trim()
                    ),
                    rescue_plan: None,
                });
                Decimal::ZERO
            } else {
                marc.eisbe
            };
            marc_info.insert(
                (marc.werks.trim().to_string(), marc.matnr.trim().to_string()),
                (eisbe, marc.plifz),
            );
        }
    }

    // Build global S/4 unrestricted donor pool per canonical PartId.
    let mut donors_by_part: BTreeMap<String, Vec<S4DonorSlot>> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        // Aggregate MARD unrestricted by (plant, lgort, matnr).
        let mut mard_unrestricted: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
        for m in &s4.mard {
            if m.labst > Decimal::ZERO {
                let entry = mard_unrestricted
                    .entry((
                        m.werks.trim().to_string(),
                        m.lgort.trim().to_string(),
                        m.matnr.trim().to_string(),
                    ))
                    .or_insert(Decimal::ZERO);
                *entry = entry.saturating_add(m.labst);
            }
        }

        // Track safety stock applied once per (plant, matnr) across its storage locations.
        let mut plant_safety_assigned: BTreeSet<(String, String)> = BTreeSet::new();
        for ((werks, lgort, matnr), labst) in mard_unrestricted {
            let co = s4.resolve_company_for_plant(&werks);
            let (eisbe_raw, plifz_raw) = marc_info
                .get(&(werks.clone(), matnr.clone()))
                .copied()
                .unwrap_or((Decimal::ZERO, 5));
            let safety_stock = if plant_safety_assigned.insert((werks.clone(), matnr.clone())) {
                eisbe_raw
            } else {
                Decimal::ZERO
            };
            let lead_days = if plifz_raw == 0 { 5 } else { plifz_raw };
            let unit = mara_index
                .get(&matnr)
                .and_then(|m| Unit::parse(&m.meins).ok())
                .unwrap_or(Unit::Ea);

            donors_by_part.entry(matnr).or_default().push(S4DonorSlot {
                company: co,
                plant: PlantId::from(werks),
                lgort: StorageLocation::from(lgort),
                unit,
                unrestricted_before: labst,
                remaining_qty: labst,
                safety_stock,
                lead_days,
            });
        }
    }

    // Sort donors deterministically: highest excess above safety stock first, then shortest lead time.
    for slots in donors_by_part.values_mut() {
        slots.sort_by(|a, b| {
            let ex_a = a.remaining_qty.saturating_sub(a.safety_stock).max(Decimal::ZERO);
            let ex_b = b.remaining_qty.saturating_sub(b.safety_stock).max(Decimal::ZERO);
            ex_b.cmp(&ex_a)
                .then_with(|| a.lead_days.cmp(&b.lead_days))
                .then_with(|| a.company.cmp(&b.company))
                .then_with(|| a.plant.cmp(&b.plant))
                .then_with(|| a.lgort.cmp(&b.lgort))
        });
    }

    for b1 in &snapshot.b1_extracts {
        let sku_to_corp = build_b1_sku_to_corp(b1);
        let oitm_unit: BTreeMap<String, Unit> = b1
            .oitm
            .iter()
            .map(|r| {
                (
                    r.item_code.trim().to_string(),
                    Unit::parse(&r.invntry_uom).unwrap_or(Unit::Ea),
                )
            })
            .collect();

        // Compute total local OITW on-hand and committed per item.
        let mut local_on_hand: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut local_committed: BTreeMap<String, Decimal> = BTreeMap::new();
        for w in &b1.oitw {
            let item = w.item_code.trim().to_string();
            let oh = local_on_hand.entry(item.clone()).or_insert(Decimal::ZERO);
            *oh = oh.saturating_add(w.on_hand);
            let comm = local_committed.entry(item).or_insert(Decimal::ZERO);
            *comm = comm.saturating_add(w.is_commited);
        }

        // Gather all open ORDR + RDR1 demand lines.
        let open_orders: BTreeMap<u64, &crate::b1::OrdrRow> = b1
            .ordr
            .iter()
            .filter(|o| o.is_open())
            .map(|o| (o.doc_entry, o))
            .collect();

        let mut total_extracted_open_demand: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut demand_lines: Vec<(&crate::b1::OrdrRow, &crate::b1::Rdr1Row)> = Vec::new();
        for line in &b1.rdr1 {
            if let Some(&hdr) = open_orders.get(&line.doc_entry) {
                let open_qty = line.effective_open_qty();
                if open_qty > Decimal::ZERO {
                    let dem = total_extracted_open_demand
                        .entry(line.item_code.trim().to_string())
                        .or_insert(Decimal::ZERO);
                    *dem = dem.saturating_add(open_qty);
                    demand_lines.push((hdr, line));
                }
            }
        }

        // Local available pool per item, avoiding double-counting B1's own IsCommited for extracted ORDRs.
        let mut local_pool: BTreeMap<String, Decimal> = BTreeMap::new();
        for (item, &extracted_dem) in &total_extracted_open_demand {
            let oh = local_on_hand.get(item).copied().unwrap_or(Decimal::ZERO);
            let comm = local_committed.get(item).copied().unwrap_or(Decimal::ZERO);
            let other_committed = comm.saturating_sub(extracted_dem).max(Decimal::ZERO);
            local_pool.insert(item.clone(), oh.saturating_sub(other_committed).max(Decimal::ZERO));
        }

        // Serve earliest due/ship dates first.
        demand_lines.sort_by_key(|(hdr, line)| {
            (
                line.ship_date.unwrap_or(hdr.doc_due_date),
                hdr.doc_entry,
                line.line_num,
            )
        });

        for (hdr, line) in demand_lines {
            let item_code = line.item_code.trim().to_string();
            let demanded = line.effective_open_qty();
            let avail_entry = local_pool.entry(item_code.clone()).or_insert(Decimal::ZERO);
            let local_alloc = (*avail_entry).min(demanded);
            *avail_entry = avail_entry.saturating_sub(local_alloc);
            let shortfall = demanded.saturating_sub(local_alloc);

            if shortfall <= snapshot.config.qty_tolerance {
                continue;
            }

            let canon_part = sku_to_corp
                .get(&item_code)
                .cloned()
                .unwrap_or_else(|| item_code.clone());
            let demand_unit = oitm_unit.get(&item_code).copied().unwrap_or(Unit::Ea);

            let Some(donors) = donors_by_part.get_mut(&canon_part) else {
                continue;
            };

            let mut still_needed = shortfall;
            let mut legs = Vec::new();
            let mut donor_entities: BTreeSet<CompanyCode> = BTreeSet::new();

            // Pass 1: pull excess above safety stock from S/4 donors.
            // Pass 2 (only if protect_donor_safety_stock == false): pull remaining unrestricted stock.
            let passes: &[bool] = if snapshot.config.protect_donor_safety_stock {
                &[true]
            } else {
                &[true, false]
            };

            for &respect_safety in passes {
                if still_needed <= snapshot.config.qty_tolerance {
                    break;
                }
                for slot in donors.iter_mut() {
                    if still_needed <= snapshot.config.qty_tolerance {
                        break;
                    }
                    let floor = if respect_safety {
                        slot.safety_stock.max(Decimal::ZERO)
                    } else {
                        Decimal::ZERO
                    };
                    let transferable_in_donor_unit =
                        slot.remaining_qty.saturating_sub(floor).max(Decimal::ZERO);
                    if transferable_in_donor_unit <= snapshot.config.qty_tolerance {
                        continue;
                    }
                    // Convert donor stock into demand unit if compatible; skip if incompatible dimension.
                    let Ok(transferable_conv) =
                        Qty::new(transferable_in_donor_unit, slot.unit).convert_to(demand_unit)
                    else {
                        continue;
                    };
                    let take_in_demand_unit = still_needed.min(transferable_conv.value);
                    if take_in_demand_unit <= snapshot.config.qty_tolerance {
                        continue;
                    }
                    let Ok(take_in_donor_unit) =
                        Qty::new(take_in_demand_unit, demand_unit).convert_to(slot.unit)
                    else {
                        continue;
                    };

                    slot.remaining_qty = slot
                        .remaining_qty
                        .saturating_sub(take_in_donor_unit.value)
                        .max(Decimal::ZERO);
                    still_needed = still_needed
                        .saturating_sub(take_in_demand_unit)
                        .max(Decimal::ZERO);
                    donor_entities.insert(slot.company.clone());

                    legs.push(RescueTransferLeg {
                        from_company: slot.company.clone(),
                        from_plant: slot.plant.clone(),
                        from_storage_location: slot.lgort.clone(),
                        to_company: b1.company_code.clone(),
                        to_plant: b1.plant_id.clone(),
                        to_warehouse: StorageLocation::from(line.whs_code.trim()),
                        canonical_part_id: PartId::from(canon_part.as_str()),
                        b1_item_code: item_code.clone(),
                        transfer_qty: take_in_demand_unit,
                        unit: demand_unit,
                        donor_unrestricted_before: slot.unrestricted_before,
                        donor_safety_stock: slot.safety_stock,
                        estimated_lead_days: slot.lead_days,
                    });
                }
            }

            if legs.is_empty() {
                continue;
            }

            let rescued_qty = shortfall.saturating_sub(still_needed).max(Decimal::ZERO);
            let plan = RescueTransferPlan {
                b1_entity: b1.company_code.clone(),
                b1_plant: b1.plant_id.clone(),
                b1_doc_num: hdr.doc_num.clone(),
                customer_code: hdr.card_code.clone(),
                canonical_part_id: PartId::from(canon_part.as_str()),
                b1_item_code: item_code.clone(),
                demanded_qty: demanded,
                local_available_qty: local_alloc,
                shortfall_qty: shortfall,
                rescued_qty,
                remaining_gap_qty: still_needed,
                unit: demand_unit,
                legs: legs.clone(),
            };

            let mut entities = vec![b1.company_code.clone()];
            entities.extend(donor_entities);

            let leg_summary: Vec<String> = legs
                .iter()
                .map(|l| {
                    format!(
                        "{} {} from {}/{}/{} (lead {}d)",
                        l.transfer_qty,
                        l.unit,
                        l.from_company,
                        l.from_plant,
                        l.from_storage_location,
                        l.estimated_lead_days
                    )
                })
                .collect();

            let severity = if still_needed > snapshot.config.qty_tolerance {
                AnomalySeverity::Critical
            } else {
                AnomalySeverity::Error
            };

            anomalies.push(ShadowAnomaly {
                code: "ATP-BLIND-B1-STOCKOUT".into(),
                severity,
                category: AnomalyCategory::BlindRegionalAtpGap,
                entities,
                record_id: format!("ORDR:{}:{}:{item_code}", b1.company_code, hdr.doc_num),
                description: format!(
                    "Blind regional B1 stockout on {} ORDR '{}' (customer '{}') for '{}' (corp '{}'): demanded {demanded} {}, local OITW available {local_alloc} {}, shortfall {shortfall} {}, while core S/4 holds {rescued_qty} {} transferable unrestricted stock",
                    b1.company_code,
                    hdr.doc_num,
                    hdr.card_code,
                    item_code,
                    canon_part,
                    demand_unit,
                    demand_unit,
                    demand_unit,
                    demand_unit
                ),
                remediation: format!(
                    "Execute intercompany STO rescue transfer to {}/{}: {}",
                    b1.plant_id,
                    line.whs_code,
                    leg_summary.join(" + ")
                ),
                rescue_plan: Some(plan.clone()),
            });
            rescue_plans.push(plan);
        }
    }
}

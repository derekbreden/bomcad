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

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, CompanyCode, Currency, Dimension, FxTable, Money, PartId, PlantId, Qty,
    StorageLocation, Unit, accounts,
};
use bomcad_scene::{Scene, body_name};

use crate::b1::B1Extract;
use crate::s4::{
    S4Extract, S4LandscapeContext, StkoIndex, StkoLookup, normalize_company_code,
};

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
            set.insert(normalize_company_code(co.as_str()));
        }
        for co in s4.plant_to_company.values() {
            set.insert(normalize_company_code(co.as_str()));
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
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);
    let s4_entities = all_s4_companies(snapshot);

    // 1a. Duplicate MATNR & normalized SKU collisions inside S/4 MARA + invalid UoMs.
    // Index MARA across ALL S4Extracts first so split extracts (e.g. corporate MARA + plant STPO)
    // validate STPO UoMs against the full corporate material catalog.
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
    }

    // Validate STPO line UoMs and STPO vs child MARA dimension consistency across all S4Extracts.
    for s4 in &snapshot.s4_extracts {
        for item in &s4.stpo {
            let child = item.idnrk.trim();
            let plant_co = if item.werks.trim().is_empty() {
                s4_entities.clone()
            } else {
                vec![s4_ctx.resolve_company_for_plant(&item.werks)]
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

        // Validate MARC safety stock (runs even for pure S/4 snapshots without B1 extracts).
        for marc in &s4.marc {
            if marc.eisbe < Decimal::ZERO {
                let co = s4_ctx.resolve_company_for_plant(marc.werks.trim());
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

fn select_primary_bom_key<'a, T>(
    variants: &'a BTreeMap<(String, String), T>,
) -> Option<(&'a (String, String), &'a T)> {
    variants
        .iter()
        .find(|((stlan, stlal), _)| stlan == "1" && stlal == "01")
        .or_else(|| variants.iter().find(|((stlan, _), _)| stlan == "1"))
        .or_else(|| variants.iter().find(|((_, stlal), _)| stlal == "01"))
        .or_else(|| variants.iter().next())
}

#[derive(Debug, Default, Clone, Copy)]
struct Mb51AuditStats {
    net_val: Decimal,
    net_qty: Decimal,
    rcpt_val: Decimal,
    rcpt_qty: Decimal,
}

impl Mb51AuditStats {
    fn record_checked(
        &mut self,
        amt_abs: Decimal,
        qty_abs: Decimal,
        direction_sign: i32,
    ) -> bool {
        let (signed_val, signed_qty) = if direction_sign < 0 {
            (-amt_abs, -qty_abs)
        } else {
            (amt_abs, qty_abs)
        };
        let mut overflow = false;
        match self.net_val.checked_add(signed_val) {
            Some(v) => self.net_val = v,
            None => {
                self.net_val = self.net_val.saturating_add(signed_val);
                overflow = true;
            }
        }
        match self.net_qty.checked_add(signed_qty) {
            Some(q) => self.net_qty = q,
            None => {
                self.net_qty = self.net_qty.saturating_add(signed_qty);
                overflow = true;
            }
        }
        if direction_sign > 0 && (qty_abs > Decimal::ZERO || amt_abs > Decimal::ZERO) {
            match self.rcpt_val.checked_add(amt_abs) {
                Some(v) => self.rcpt_val = v,
                None => {
                    self.rcpt_val = self.rcpt_val.saturating_add(amt_abs);
                    overflow = true;
                }
            }
            match self.rcpt_qty.checked_add(qty_abs) {
                Some(q) => self.rcpt_qty = q,
                None => {
                    self.rcpt_qty = self.rcpt_qty.saturating_add(qty_abs);
                    overflow = true;
                }
            }
        }
        !overflow
    }

    fn effective_unit_cost(&self) -> Option<Option<Decimal>> {
        if self.net_qty > Decimal::ZERO && self.net_val >= Decimal::ZERO {
            Some(self.net_val.checked_div(self.net_qty))
        } else if self.rcpt_qty > Decimal::ZERO && self.rcpt_val > Decimal::ZERO {
            Some(self.rcpt_val.checked_div(self.rcpt_qty))
        } else {
            None
        }
    }
}

fn audit_drifted_and_broken_boms(
    snapshot: &SapLandscapeSnapshot,
    anomalies: &mut Vec<ShadowAnomaly>,
) {
    let mara_index = build_mara_index(snapshot);
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);
    let s4_entities = all_s4_companies(snapshot);
    let stko_index = StkoIndex::from_extracts(&snapshot.s4_extracts);

    // Validate STKO headers and track active plant-specific BOM header overrides.
    let mut plant_bom_headers: BTreeMap<PlantId, BTreeSet<(String, String, String)>> =
        BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for hdr in &s4.stko {
            let stlnr = hdr.stlnr.trim().to_string();
            let werks = hdr.werks.trim().to_string();
            let stlan = hdr.stlan.trim().to_string();
            let stlal = hdr.stlal.trim().to_string();
            let matnr = hdr.matnr.trim().to_string();
            let co = if werks.is_empty() {
                s4_entities
                    .first()
                    .cloned()
                    .unwrap_or_else(|| CompanyCode::from("S4"))
            } else {
                s4_ctx.resolve_company_for_plant(&werks)
            };
            if let (Some(from), Some(to)) = (hdr.datuv, hdr.datub)
                && from > to
            {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-DATES".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co.clone()],
                    record_id: format!("STKO:{stlnr}:{matnr}"),
                    description: format!(
                        "S/4 STKO BOM header '{stlnr}' for '{matnr}' has inverted validity window ({from} > {to})"
                    ),
                    remediation: "Correct STKO DATUV/DATUB validity dates".into(),
                    rescue_plan: None,
                });
            }
            if hdr.bmeng <= Decimal::ZERO {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-QTY".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co],
                    record_id: format!("STKO:{stlnr}:{matnr}"),
                    description: format!(
                        "S/4 STKO BOM header '{stlnr}' for '{matnr}' has non-positive base quantity BMENG={}",
                        hdr.bmeng
                    ),
                    remediation: "Set a positive base quantity in STKO-BMENG".into(),
                    rescue_plan: None,
                });
            }
            if !werks.is_empty() && hdr.is_active_on(snapshot.as_of_date) && !matnr.is_empty() {
                plant_bom_headers
                    .entry(PlantId::from(werks.as_str()))
                    .or_default()
                    .insert((matnr, stlan, stlal));
            }
        }
    }

    // Track S/4 BOMs by (company, plant, stlan, stlal) so usages & alternatives never double-count.
    // s4_boms[(company, plant, stlan, stlal)][parent][child] = (qty_per_1_parent, Option<Unit>)
    type BomMap = BTreeMap<String, BTreeMap<String, (Decimal, Option<Unit>)>>;
    let mut s4_boms_by_scope: BTreeMap<(CompanyCode, PlantId, String, String), BomMap> =
        BTreeMap::new();
    let mut s4_global_edges: Vec<(String, String, String, String)> = Vec::new();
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
            let co = s4_ctx.resolve_company_for_plant(&marc.werks);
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
            let hdr_opt = match stko_index.resolve(
                &item.stlnr,
                &item.werks,
                &parent,
                snapshot.as_of_date,
            ) {
                StkoLookup::AllExpired => continue,
                StkoLookup::Active(h) => Some(h),
                StkoLookup::NoHeader => None,
            };
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim().to_string()
            } else if let Some(h) = hdr_opt
                && !h.werks.trim().is_empty()
            {
                h.werks.trim().to_string()
            } else {
                "GLOBAL".to_string()
            };
            let plant = PlantId::from(werks.as_str());
            let co = if werks == "GLOBAL" {
                s4_entities
                    .first()
                    .cloned()
                    .unwrap_or_else(|| CompanyCode::from("S4"))
            } else {
                s4_ctx.resolve_company_for_plant(&werks)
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

            if item.menge <= Decimal::ZERO {
                continue;
            }

            s4_children_by_plant
                .entry((plant.clone(), parent.clone()))
                .or_default()
                .insert(child.clone());

            let (stlan, stlal) = hdr_opt
                .map(|h| (h.stlan.trim().to_string(), h.stlal.trim().to_string()))
                .unwrap_or_default();
            if werks == "GLOBAL" {
                s4_global_edges.push((parent.clone(), child.clone(), stlan.clone(), stlal.clone()));
            } else {
                plant_bom_headers
                    .entry(plant.clone())
                    .or_default()
                    .insert((parent.clone(), stlan.clone(), stlal.clone()));
            }
            let base_qty = match hdr_opt {
                Some(h) if h.bmeng <= Decimal::ZERO => continue,
                Some(h) => h.bmeng,
                None => Decimal::ONE,
            };
            let norm_menge = if base_qty == Decimal::ONE {
                Some(item.menge)
            } else {
                item.menge.checked_div(base_qty).map(|v| v.normalize())
            };
            let Some(norm_menge) = norm_menge else {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-QTY-OVERFLOW".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![co],
                    record_id: format!("STPO:{}:{parent}:{child}", item.stlnr),
                    description: format!(
                        "S/4 STPO quantity normalization overflow for '{parent} -> {child}' in plant '{plant}' ({} / {base_qty})",
                        item.menge
                    ),
                    remediation: format!(
                        "Verify STPO MENGE and STKO BMENG for '{parent} -> {child}' in BOM '{}'",
                        item.stlnr
                    ),
                    rescue_plan: None,
                });
                continue;
            };

            let unit = Unit::parse(&item.meins).ok();
            let child_map = s4_boms_by_scope
                .entry((co.clone(), plant.clone(), stlan, stlal))
                .or_default()
                .entry(parent.clone())
                .or_default();
            if let Some(entry) = child_map.get_mut(&child) {
                let add_qty = match (unit, entry.1) {
                    (Some(nu), Some(eu)) if nu != eu => {
                        match Qty::new(norm_menge, nu).convert_to(eu) {
                            Ok(conv) => Some(conv.value),
                            Err(_) => {
                                anomalies.push(ShadowAnomaly {
                                    code: "BOM-UOM-MISMATCH".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::DriftedOrBrokenBom,
                                    entities: vec![co.clone()],
                                    record_id: format!("STPO-UOM:{}:{parent}:{child}", item.stlnr),
                                    description: format!(
                                        "S/4 BOM '{}' combines incompatible/ambiguous UoMs ({nu} vs {eu}) for component '{child}' under '{parent}'",
                                        item.stlnr
                                    ),
                                    remediation: format!(
                                        "Standardize STPO-MEINS for all lines of '{child}' in BOM '{}'",
                                        item.stlnr
                                    ),
                                    rescue_plan: None,
                                });
                                None
                            }
                        }
                    }
                    _ => Some(norm_menge),
                };
                if let Some(add_qty) = add_qty {
                    match entry.0.checked_add(add_qty) {
                        Some(sum) => entry.0 = sum,
                        None => {
                            entry.0 = entry.0.saturating_add(add_qty);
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
            } else {
                child_map.insert(child.clone(), (norm_menge, unit));
            }
        }
    }

    // 2a. S/4 BOM Cycles (GLOBAL scope + per named plant with applicable GLOBAL BOMs merged)
    let mut global_cycles: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut reported_plant_cycles: BTreeSet<(CompanyCode, PlantId, Vec<String>)> = BTreeSet::new();
    for ((co, plant, _stlan, _stlal), bom_map) in &s4_boms_by_scope {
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
            if !global_cycles.insert(cycle.clone()) {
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

    for ((co, plant, stlan, stlal), bom_map) in &s4_boms_by_scope {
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
            let compatible_variant = (g_stlan == stlan && g_stlal == stlal)
                || (g_stlan.is_empty() && g_stlal.is_empty());
            let is_overridden = overridden.is_some_and(|set| {
                set.contains(&(g_parent.clone(), g_stlan.clone(), g_stlal.clone()))
            });
            if compatible_variant && !is_overridden {
                adj.entry(g_parent.clone())
                    .or_default()
                    .insert(g_child.clone());
            }
        }
        for cycle in detect_cycles(&adj) {
            if global_cycles.contains(&cycle)
                || !reported_plant_cycles.insert((co.clone(), plant.clone(), cycle.clone()))
            {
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

    // 2b. S/4 Broken Phantoms (empty child BOM in this plant or GLOBAL, or carries physical MARD stock)
    for ((co, plant, matnr), sources) in &s4_phantoms {
        let src_desc: Vec<&str> = sources.iter().map(String::as_str).collect();
        let has_children = s4_children_by_plant
            .get(&(plant.clone(), matnr.clone()))
            .is_some_and(|c| !c.is_empty())
            || s4_children_by_plant
                .get(&(PlantId::from("GLOBAL"), matnr.clone()))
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

        let mut oitt_base_qty: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut oitt_invalid: BTreeSet<String> = BTreeSet::new();
        for hdr in &b1.oitt {
            let code = hdr.code.trim().to_string();
            if hdr.quantity <= Decimal::ZERO {
                oitt_invalid.insert(code.clone());
                anomalies.push(ShadowAnomaly {
                    code: "BOM-INVALID-QTY".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("OITT:{}:{code}", b1.company_code),
                    description: format!(
                        "B1 OITT BOM header '{code}' in {} has non-positive base quantity {}",
                        b1.company_code, hdr.quantity
                    ),
                    remediation: "Set a positive base quantity in B1 OITT.Quantity".into(),
                    rescue_plan: None,
                });
            } else {
                oitt_base_qty.insert(code, hdr.quantity);
            }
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

            let canon_parent = sku_to_corp.get(&father).cloned().unwrap_or_else(|| father.clone());
            let canon_child = sku_to_corp.get(&child).cloned().unwrap_or_else(|| child.clone());
            b1_adj
                .entry(canon_parent.clone())
                .or_default()
                .insert(canon_child.clone());

            if line.quantity <= Decimal::ZERO || oitt_invalid.contains(&father) {
                continue;
            }
            let base_qty = oitt_base_qty
                .get(&father)
                .copied()
                .unwrap_or(Decimal::ONE);
            let norm_qty = if base_qty == Decimal::ONE {
                Some(line.quantity)
            } else {
                line.quantity.checked_div(base_qty).map(|v| v.normalize())
            };
            let Some(norm_qty) = norm_qty else {
                anomalies.push(ShadowAnomaly {
                    code: "BOM-QTY-OVERFLOW".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::DriftedOrBrokenBom,
                    entities: vec![b1.company_code.clone()],
                    record_id: format!("ITT1:{}:{canon_parent}:{canon_child}", b1.company_code),
                    description: format!(
                        "B1 ITT1 quantity normalization overflow for '{canon_parent} -> {canon_child}' in {} ({} / {base_qty})",
                        b1.company_code, line.quantity
                    ),
                    remediation: format!(
                        "Verify ITT1/OITT quantities for '{canon_parent} -> {canon_child}' in {}",
                        b1.company_code
                    ),
                    rescue_plan: None,
                });
                continue;
            };
            let unit = oitm_units.get(&child).copied().flatten();
            let child_map = b1_canon_boms.entry(canon_parent.clone()).or_default();
            if let Some(entry) = child_map.get_mut(&canon_child) {
                let add_qty = match (unit, entry.1) {
                    (Some(nu), Some(eu)) if nu != eu => {
                        match Qty::new(norm_qty, nu).convert_to(eu) {
                            Ok(conv) => Some(conv.value),
                            Err(_) => {
                                anomalies.push(ShadowAnomaly {
                                    code: "BOM-UOM-MISMATCH".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::DriftedOrBrokenBom,
                                    entities: vec![b1.company_code.clone()],
                                    record_id: format!(
                                        "ITT1-UOM:{}:{canon_parent}:{canon_child}",
                                        b1.company_code
                                    ),
                                    description: format!(
                                        "B1 ITT1 BOM '{canon_parent}' in {} combines incompatible/ambiguous UoMs ({nu} vs {eu}) for component '{canon_child}'",
                                        b1.company_code
                                    ),
                                    remediation: format!(
                                        "Standardize OITM InvntryUom for '{canon_child}' lines in {}",
                                        b1.company_code
                                    ),
                                    rescue_plan: None,
                                });
                                None
                            }
                        }
                    }
                    _ => Some(norm_qty),
                };
                if let Some(add_qty) = add_qty {
                    match entry.0.checked_add(add_qty) {
                        Some(sum) => entry.0 = sum,
                        None => {
                            entry.0 = entry.0.saturating_add(add_qty);
                            anomalies.push(ShadowAnomaly {
                                code: "BOM-QTY-OVERFLOW".into(),
                                severity: AnomalySeverity::Critical,
                                category: AnomalyCategory::DriftedOrBrokenBom,
                                entities: vec![b1.company_code.clone()],
                                record_id: format!(
                                    "ITT1:{}:{canon_parent}:{canon_child}",
                                    b1.company_code
                                ),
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
            } else {
                child_map.insert(canon_child.clone(), (norm_qty, unit));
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

        // Cross-entity BOM drift between each S/4 plant and this regional B1 entity,
        // scoped cleanly by (STLAN, STLAL) so usages/alternatives never double-count.
        let mut s4_by_plant: BTreeMap<(CompanyCode, PlantId), BTreeMap<(String, String), &BomMap>> =
            BTreeMap::new();
        for ((s4_co, s4_plant, stlan, stlal), s4_bom) in &s4_boms_by_scope {
            s4_by_plant
                .entry((s4_co.clone(), s4_plant.clone()))
                .or_default()
                .insert((stlan.clone(), stlal.clone()), s4_bom);
        }

        for ((s4_co, s4_plant), variants) in &s4_by_plant {
            for (parent, b1_children) in &b1_canon_boms {
                let matching_variants: BTreeMap<
                    (String, String),
                    &BTreeMap<String, (Decimal, Option<Unit>)>,
                > = variants
                    .iter()
                    .filter_map(|(k, bom)| bom.get(parent).map(|c| (k.clone(), c)))
                    .collect();
                if matching_variants.is_empty() {
                    continue;
                }

                let compute_drift = |s4_children: &BTreeMap<String, (Decimal, Option<Unit>)>| {
                    let mut missing_in_b1 = Vec::new();
                    let mut extra_in_b1 = Vec::new();
                    let mut qty_diffs = Vec::new();
                    for (child, (s4_qty, s4_unit)) in s4_children {
                        match b1_children.get(child) {
                            None => missing_in_b1.push(format!("{child} (qty {s4_qty})")),
                            Some((b1_qty, b1_unit)) => match (*s4_unit, *b1_unit) {
                                (Some(su), Some(bu)) if su != bu => {
                                    match Qty::new(*b1_qty, bu).convert_to(su) {
                                        Ok(conv) => {
                                            let qty_drift = match s4_qty.checked_sub(conv.value) {
                                                Some(diff) => {
                                                    diff.abs() > snapshot.config.qty_tolerance
                                                }
                                                None => true,
                                            };
                                            if qty_drift {
                                                qty_diffs.push(format!(
                                                    "{child} (S/4={s4_qty} {su}, B1={b1_qty} {bu})"
                                                ));
                                            }
                                        }
                                        Err(_) => {
                                            qty_diffs.push(format!(
                                                "{child} (incompatible/ambiguous UoM: S/4={s4_qty} {su} vs B1={b1_qty} {bu})"
                                            ));
                                        }
                                    }
                                }
                                _ => {
                                    let qty_drift = match s4_qty.checked_sub(*b1_qty) {
                                        Some(diff) => diff.abs() > snapshot.config.qty_tolerance,
                                        None => true,
                                    };
                                    if qty_drift {
                                        qty_diffs.push(format!(
                                            "{child} (S/4={s4_qty}, B1={b1_qty})"
                                        ));
                                    }
                                }
                            },
                        }
                    }
                    for (child, (b1_qty, _)) in b1_children {
                        if !s4_children.contains_key(child) {
                            extra_in_b1.push(format!("{child} (qty {b1_qty})"));
                        }
                    }
                    (missing_in_b1, extra_in_b1, qty_diffs)
                };

                // If any active (STLAN, STLAL) variant matches B1 cleanly, no drift exists.
                let any_exact_match = matching_variants.values().any(|s4_children| {
                    let (m, e, q) = compute_drift(s4_children);
                    m.is_empty() && e.is_empty() && q.is_empty()
                });
                if any_exact_match {
                    continue;
                }

                let Some((_, primary_children)) = select_primary_bom_key(&matching_variants) else {
                    continue;
                };
                let (missing_in_b1, extra_in_b1, qty_diffs) = compute_drift(primary_children);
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

    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);
    let s4_entities = all_s4_companies(snapshot);
    let stko_index = StkoIndex::from_extracts(&snapshot.s4_extracts);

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

    // Collect phantom part set and plant-scoped + plant-agnostic STPO children,
    // normalized by active STKO.BMENG and scoped by (STLAN, STLAL).
    let mut marc_defined: BTreeSet<(String, String)> = BTreeSet::new();
    let mut marc_phantoms: BTreeSet<(String, String)> = BTreeSet::new();
    let mut plant_agnostic_phantoms: BTreeSet<String> = BTreeSet::new();
    let mut global_phantoms: BTreeSet<String> = BTreeSet::new();
    for s4 in &snapshot.s4_extracts {
        for marc in &s4.marc {
            let w = marc.werks.trim().to_string();
            let m = marc.matnr.trim().to_string();
            if !w.is_empty() {
                marc_defined.insert((w.clone(), m.clone()));
            }
            if marc.is_phantom() {
                if w.is_empty() {
                    plant_agnostic_phantoms.insert(m.clone());
                } else {
                    marc_phantoms.insert((w, m.clone()));
                }
                global_phantoms.insert(m);
            }
        }
    }

    type BomVariants = BTreeMap<(String, String), Vec<ErpBomComponent>>;
    let mut bom_by_plant: BTreeMap<(String, String), BomVariants> = BTreeMap::new();
    let mut bom_global: BTreeMap<String, BomVariants> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for item in &s4.stpo {
            if !item.is_active_on(snapshot.as_of_date) || item.menge <= Decimal::ZERO {
                continue;
            }
            let parent = item.matnr.trim().to_string();
            let hdr_opt = match stko_index.resolve(
                &item.stlnr,
                &item.werks,
                &parent,
                snapshot.as_of_date,
            ) {
                StkoLookup::AllExpired => continue,
                StkoLookup::Active(h) => Some(h),
                StkoLookup::NoHeader => None,
            };
            let base_qty = match hdr_opt {
                Some(h) if h.bmeng <= Decimal::ZERO => continue,
                Some(h) => h.bmeng,
                None => Decimal::ONE,
            };
            let norm_qty = if base_qty == Decimal::ONE {
                item.menge
            } else {
                let Some(q) = item.menge.checked_div(base_qty).map(|v| v.normalize()) else {
                    continue;
                };
                q
            };
            let werks = if !item.werks.trim().is_empty() {
                item.werks.trim().to_string()
            } else if let Some(h) = hdr_opt
                && !h.werks.trim().is_empty()
            {
                h.werks.trim().to_string()
            } else {
                String::new()
            };
            let variant_key = hdr_opt
                .map(|h| (h.stlan.trim().to_string(), h.stlal.trim().to_string()))
                .unwrap_or_default();
            let child = item.idnrk.trim().to_string();
            let comp = ErpBomComponent {
                child,
                qty: norm_qty,
                unit: Unit::parse(&item.meins).ok(),
                is_phantom: item.is_phantom(),
            };
            if !werks.is_empty() {
                bom_by_plant
                    .entry((werks, parent))
                    .or_default()
                    .entry(variant_key)
                    .or_default()
                    .push(comp);
            } else {
                bom_global
                    .entry(parent)
                    .or_default()
                    .entry(variant_key)
                    .or_default()
                    .push(comp);
            }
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
            if s4_ctx.plant_to_company.contains_key(p) {
                found.push(s4_ctx.resolve_company_for_plant(p.as_str()));
            }
            for b1 in &snapshot.b1_extracts {
                if &b1.plant_id == p {
                    let b1_co = normalize_company_code(b1.company_code.as_str());
                    if !found.contains(&b1_co) {
                        found.push(b1_co);
                    }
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
            by_plant: &'a BTreeMap<(String, String), BomVariants>,
            global: &'a BTreeMap<String, BomVariants>,
            marc_defined: &'a BTreeSet<(String, String)>,
            marc_phantoms: &'a BTreeSet<(String, String)>,
            plant_agnostic_phantoms: &'a BTreeSet<String>,
            global_phantoms: &'a BTreeSet<String>,
        }

        impl<'a> BomLookup<'a> {
            fn children(&self, parent: &str) -> Option<&'a [ErpBomComponent]> {
                if !self.plant.is_empty() {
                    if let Some(variants) = self
                        .by_plant
                        .get(&(self.plant.to_string(), parent.to_string()))
                        && let Some((_, v)) = select_primary_bom_key(variants)
                    {
                        return Some(v.as_slice());
                    }
                    return self
                        .global
                        .get(parent)
                        .and_then(select_primary_bom_key)
                        .map(|(_, v)| v.as_slice());
                }
                if let Some(variants) = self.global.get(parent)
                    && let Some((_, v)) = select_primary_bom_key(variants)
                {
                    return Some(v.as_slice());
                }
                // Plant-less scene with no plant-agnostic BOM: pick a single deterministic plant
                // rather than summing across multiple plants.
                self.by_plant
                    .iter()
                    .find(|((_, p), _)| p == parent)
                    .and_then(|(_, variants)| select_primary_bom_key(variants))
                    .map(|(_, v)| v.as_slice())
            }

            fn is_phantom(&self, comp: &ErpBomComponent) -> bool {
                if comp.is_phantom {
                    return true;
                }
                if !self.plant.is_empty() {
                    let key = (self.plant.to_string(), comp.child.clone());
                    if self.marc_defined.contains(&key) {
                        return self.marc_phantoms.contains(&key);
                    }
                    return self.plant_agnostic_phantoms.contains(&comp.child);
                }
                self.global_phantoms.contains(&comp.child)
            }
        }

        let lookup = BomLookup {
            plant: &plant_str,
            by_plant: &bom_by_plant,
            global: &bom_global,
            marc_defined: &marc_defined,
            marc_phantoms: &marc_phantoms,
            plant_agnostic_phantoms: &plant_agnostic_phantoms,
            global_phantoms: &global_phantoms,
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
                            && (lookup.is_phantom(comp)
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
                            if let Some(e) = out.get_mut(pid) {
                                let add_qty = match (*unit, e.1) {
                                    (Some(nu), Some(eu)) if nu != eu => {
                                        Qty::new(scaled_qty, nu)
                                            .convert_to(eu)
                                            .map(|c| c.value)
                                            .unwrap_or(scaled_qty)
                                    }
                                    _ => scaled_qty,
                                };
                                match e.0.checked_add(add_qty) {
                                    Some(sum) => e.0 = sum,
                                    None => {
                                        overflows.insert(pid.clone());
                                        e.0 = e.0.saturating_add(add_qty);
                                    }
                                }
                            } else {
                                out.insert(pid.clone(), (scaled_qty, *unit));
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
            // Compare against all non-phantom leaf components across active BOMs for this scope
            // (plant-scoped when attachment.plant is set, else plant-agnostic or a single plant).
            let mut scoped_parents: BTreeMap<String, &[ErpBomComponent]> = BTreeMap::new();
            if !plant_str.is_empty() {
                for (parent, variants) in &bom_global {
                    if let Some((_, v)) = select_primary_bom_key(variants) {
                        scoped_parents.insert(parent.clone(), v.as_slice());
                    }
                }
                for ((w, parent), variants) in &bom_by_plant {
                    if w == &plant_str
                        && let Some((_, v)) = select_primary_bom_key(variants)
                    {
                        scoped_parents.insert(parent.clone(), v.as_slice());
                    }
                }
            } else if !bom_global.is_empty() {
                for (parent, variants) in &bom_global {
                    if let Some((_, v)) = select_primary_bom_key(variants) {
                        scoped_parents.insert(parent.clone(), v.as_slice());
                    }
                }
            } else if let Some(first_plant) = bom_by_plant.keys().next().map(|(w, _)| w.clone()) {
                for ((w, parent), variants) in &bom_by_plant {
                    if w == &first_plant
                        && let Some((_, v)) = select_primary_bom_key(variants)
                    {
                        scoped_parents.insert(parent.clone(), v.as_slice());
                    }
                }
            }
            let parents: BTreeSet<&String> = scoped_parents.keys().collect();
            for children in scoped_parents.values() {
                for comp in *children {
                    let pid = PartId::from(comp.child.as_str());
                    if lookup.is_phantom(comp)
                        || parents.contains(&comp.child)
                        || snapshot.config.cad_ignored_parts.contains(&pid)
                    {
                        continue;
                    }
                    if let Some(e) = erp_parts.get_mut(&pid) {
                        let add_qty = match (comp.unit, e.1) {
                            (Some(nu), Some(eu)) if nu != eu => Qty::new(comp.qty, nu)
                                .convert_to(eu)
                                .map(|c| c.value)
                                .unwrap_or(comp.qty),
                            _ => comp.qty,
                        };
                        match e.0.checked_add(add_qty) {
                            Some(sum) => e.0 = sum,
                            None => {
                                cad_bom_overflows.insert(pid);
                                e.0 = e.0.saturating_add(add_qty);
                            }
                        }
                    } else {
                        erp_parts.insert(pid, (comp.qty, comp.unit));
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
    let mara_index = build_mara_index(snapshot);
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);
    let b1_company_set: BTreeSet<CompanyCode> = snapshot
        .b1_extracts
        .iter()
        .map(|b| normalize_company_code(b.company_code.as_str()))
        .collect();

    // Index all S/4 VBAK + VBAP sales orders.
    let mut s4_orders: Vec<S4SalesOrderView<'_>> = Vec::new();
    let mut s4_by_vbeln: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut s4_by_bstnk: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for s4 in &snapshot.s4_extracts {
        let mut vbeln_hdr_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for hdr in &s4.vbak {
            *vbeln_hdr_counts.entry(hdr.vbeln.trim()).or_insert(0) += 1;
        }
        let mut lines_by_vbeln: BTreeMap<&str, Vec<&crate::s4::VbapRow>> = BTreeMap::new();
        for l in &s4.vbap {
            lines_by_vbeln.entry(l.vbeln.trim()).or_default().push(l);
        }
        for hdr in &s4.vbak {
            let vbeln = hdr.vbeln.trim().to_string();
            let company = s4_ctx.resolve_company_for_plant(&hdr.vkorg);
            let colliding_vbeln = vbeln_hdr_counts
                .get(hdr.vbeln.trim())
                .copied()
                .unwrap_or(0)
                > 1;
            let lines: Vec<&crate::s4::VbapRow> = lines_by_vbeln
                .get(hdr.vbeln.trim())
                .into_iter()
                .flatten()
                .copied()
                .filter(|l| {
                    !colliding_vbeln
                        || l.werks.trim().is_empty()
                        || s4_ctx.resolve_company_for_plant(&l.werks) == company
                })
                .collect();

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
            s4_by_vbeln.entry(vbeln).or_default().push(idx);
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

    let mut matched_s4_by_po: BTreeMap<usize, (CompanyCode, String)> = BTreeMap::new();

    for b1 in &snapshot.b1_extracts {
        let ocrd_map: BTreeMap<&str, &crate::b1::OcrdRow> = b1
            .ocrd
            .iter()
            .map(|r| (r.card_code.trim(), r))
            .collect();
        let sku_to_corp = build_b1_sku_to_corp(b1);
        let b1_co_norm = normalize_company_code(b1.company_code.as_str());
        let b1_item_units: BTreeMap<String, Option<Unit>> = b1
            .oitm
            .iter()
            .map(|r| {
                let u = Unit::parse(&r.buy_unit_msr)
                    .ok()
                    .or_else(|| Unit::parse(&r.invntry_uom).ok());
                (r.item_code.trim().to_string(), u)
            })
            .collect();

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

            // Match S/4 IC sales orders strictly by counterparty pair:
            // require at least one side to declare IC counterparty, target_b1_entity == Some(b1_co),
            // and ic_entity.is_none_or(|e| s4_so.company == e).
            let matches_ic_s4 = |idx: usize| -> bool {
                let s4_so = &s4_orders[idx];
                if ic_entity.is_none() && s4_so.target_b1_entity.is_none() {
                    return false;
                }
                let buyer_ok = s4_so
                    .target_b1_entity
                    .as_ref()
                    .is_some_and(|t| t == &b1_co_norm);
                let seller_ok = ic_entity.as_ref().is_none_or(|e| &s4_so.company == e);
                buyer_ok && seller_ok
            };

            let pick_candidate = |indices: &[usize]| -> Option<usize> {
                indices
                    .iter()
                    .copied()
                    .find(|&i| matches_ic_s4(i) && !matched_s4_by_po.contains_key(&i))
                    .or_else(|| indices.iter().copied().find(|&i| matches_ic_s4(i)))
            };

            let matched_idx = if !num_at_card.is_empty()
                && let Some(indices) = s4_by_vbeln.get(num_at_card)
                && let Some(idx) = pick_candidate(indices)
            {
                Some(idx)
            } else if let Some(indices) = s4_by_bstnk.get(doc_num)
                && let Some(idx) = pick_candidate(indices)
            {
                Some(idx)
            } else if !num_at_card.is_empty()
                && let Some(indices) = s4_by_bstnk.get(num_at_card)
            {
                pick_candidate(indices)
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
                    entities: vec![b1_co_norm.clone(), counterparty.clone()],
                    record_id: format!("OPOR:{}:{doc_num}", b1_co_norm),
                    description: format!(
                        "Intercompany B1 PO '{doc_num}' (NumAtCard='{num_at_card}') in {} to sister entity {} has no matching S/4 VBAK sales order",
                        b1_co_norm, counterparty
                    ),
                    remediation: format!(
                        "Create or link the counterparty S/4 intercompany sales order in {counterparty} referencing BSTNK='{doc_num}', or replace manual re-keying with BOMCAD STO"
                    ),
                    rescue_plan: None,
                });
                continue;
            };

            let s4_so = &s4_orders[s4_idx];
            if let Some((prev_co, prev_po)) = matched_s4_by_po.get(&s4_idx) {
                anomalies.push(ShadowAnomaly {
                    code: "IC-DUPLICATE-COUNTERPARTY".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::IntercompanyRekeyBreak,
                    entities: vec![b1_co_norm.clone(), s4_so.company.clone()],
                    record_id: format!(
                        "OPOR:{b1_co_norm}:{doc_num}->VBAK:{}:{}",
                        s4_so.company,
                        s4_so.header.vbeln.trim()
                    ),
                    description: format!(
                        "Duplicate intercompany B1 PO '{doc_num}' in {b1_co_norm} references S/4 SO '{}' in {}, which is already matched to B1 PO '{prev_po}' in {prev_co}",
                        s4_so.header.vbeln.trim(),
                        s4_so.company
                    ),
                    remediation: format!(
                        "Cancel duplicate B1 PO '{doc_num}' in {b1_co_norm} or create a distinct counterparty S/4 sales order in {}",
                        s4_so.company
                    ),
                    rescue_plan: None,
                });
                continue;
            }
            matched_s4_by_po.insert(s4_idx, (b1_co_norm.clone(), doc_num.to_string()));
            let pair_entities = vec![b1_co_norm.clone(), s4_so.company.clone()];
            let pair_id = format!(
                "IC:{}:OPOR:{doc_num}<->{}:VBAK:{}",
                b1_co_norm,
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

            // 4c. Aggregate POR1 & VBAP by canonical PartId (preserving UoMs for conversion)
            let mut b1_by_part: BTreeMap<String, (Decimal, Decimal, Option<Unit>)> = BTreeMap::new();
            let mut ic_overflow_parts: BTreeSet<String> = BTreeSet::new();
            let mut ic_uom_mismatch_parts: BTreeMap<String, String> = BTreeMap::new();
            for line in por_lines_by_entry.get(&po.doc_entry).into_iter().flatten() {
                let local = line.item_code.trim().to_string();
                let line_unit = b1_item_units.get(&local).copied().flatten();
                let canon = sku_to_corp.get(&local).cloned().unwrap_or(local);
                let e = b1_by_part
                    .entry(canon.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO, line_unit));
                let add_qty = match (line_unit, e.2) {
                    (Some(lu), Some(eu)) if lu != eu => {
                        match Qty::new(line.quantity, lu).convert_to(eu) {
                            Ok(q) => q.value,
                            Err(_) => {
                                ic_uom_mismatch_parts.entry(canon.clone()).or_insert_with(|| {
                                    format!("B1 PO '{doc_num}' mixes incompatible/ambiguous UoMs {lu} and {eu} on '{canon}'")
                                });
                                line.quantity
                            }
                        }
                    }
                    _ => line.quantity,
                };
                match e.0.checked_add(add_qty) {
                    Some(q) => e.0 = q,
                    None => {
                        ic_overflow_parts.insert(canon.clone());
                        e.0 = e.0.saturating_add(add_qty);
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

            let mut s4_by_part: BTreeMap<String, (Decimal, Decimal, Option<Unit>)> = BTreeMap::new();
            for line in &s4_so.lines {
                let canon = line.matnr.trim().to_string();
                let line_unit = Unit::parse(&line.vrkme).ok().or_else(|| {
                    mara_index
                        .get(&canon)
                        .and_then(|m| Unit::parse(&m.meins).ok())
                });
                let e = s4_by_part
                    .entry(canon.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO, line_unit));
                let add_qty = match (line_unit, e.2) {
                    (Some(lu), Some(eu)) if lu != eu => {
                        match Qty::new(line.kwmeng, lu).convert_to(eu) {
                            Ok(q) => q.value,
                            Err(_) => {
                                ic_uom_mismatch_parts.entry(canon.clone()).or_insert_with(|| {
                                    format!("S/4 SO '{}' mixes incompatible/ambiguous UoMs {lu} and {eu} on '{canon}'", s4_so.header.vbeln)
                                });
                                line.kwmeng
                            }
                        }
                    }
                    _ => line.kwmeng,
                };
                match e.0.checked_add(add_qty) {
                    Some(q) => e.0 = q,
                    None => {
                        ic_overflow_parts.insert(canon.clone());
                        e.0 = e.0.saturating_add(add_qty);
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
                            b1_co_norm, s4_so.company, s4_so.header.vbeln
                        ),
                        rescue_plan: None,
                    });
                    continue;
                }
                if let Some(reason) = ic_uom_mismatch_parts.get(part.as_str()) {
                    anomalies.push(ShadowAnomaly {
                        code: "IC-UOM-MISMATCH".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::IntercompanyRekeyBreak,
                        entities: pair_entities.clone(),
                        record_id: format!("{pair_id}:{part}:UOM"),
                        description: format!("Intercompany UoM mismatch on '{part}': {reason}"),
                        remediation: format!(
                            "Standardize purchasing/sales UoM for '{part}' across {b1_co_norm} OPOR '{doc_num}' and {} VBAK '{}'",
                            s4_so.company, s4_so.header.vbeln
                        ),
                        rescue_plan: None,
                    });
                    continue;
                }
                match (b1_by_part.get(part), s4_by_part.get(part)) {
                    (Some((b1_qty, _, _)), None) => {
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
                    (None, Some((s4_qty, _, _))) => {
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
                    (Some((b1_qty, b1_ext, b1_unit)), Some((s4_qty, s4_ext, s4_unit))) => {
                        let comparable_b1_qty = match (*b1_unit, *s4_unit) {
                            (Some(bu), Some(su)) if bu != su => {
                                match Qty::new(*b1_qty, bu).convert_to(su) {
                                    Ok(q) => q.value,
                                    Err(_) => {
                                        anomalies.push(ShadowAnomaly {
                                            code: "IC-UOM-MISMATCH".into(),
                                            severity: AnomalySeverity::Error,
                                            category: AnomalyCategory::IntercompanyRekeyBreak,
                                            entities: pair_entities.clone(),
                                            record_id: format!("{pair_id}:{part}:UOM"),
                                            description: format!(
                                                "Intercompany incompatible/ambiguous UoM on '{part}': B1 PO '{doc_num}' uses {b1_qty} {bu} vs S/4 SO '{}' {s4_qty} {su}",
                                                s4_so.header.vbeln
                                            ),
                                            remediation: format!(
                                                "Standardize UoM or configure explicit pack conversion for '{part}' between {b1_co_norm} OPOR '{doc_num}' and {} VBAK '{}'",
                                                s4_so.company, s4_so.header.vbeln
                                            ),
                                            rescue_plan: None,
                                        });
                                        continue;
                                    }
                                }
                            }
                            _ => *b1_qty,
                        };
                        let qty_mismatch = comparable_b1_qty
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
                                    "Intercompany re-keyed quantity mismatch on '{part}': B1 PO '{doc_num}' qty={b1_qty} (equiv {comparable_b1_qty}) vs S/4 SO '{}' qty={s4_qty}",
                                    s4_so.header.vbeln
                                ),
                                remediation: format!(
                                    "Amend B1 PO '{doc_num}' or S/4 SO '{}' so quantity for '{part}' matches exactly",
                                    s4_so.header.vbeln
                                ),
                                rescue_plan: None,
                            });
                        }

                        let b1_unit_price = if comparable_b1_qty.is_zero() {
                            Some(Decimal::ZERO)
                        } else {
                            b1_ext.checked_div(comparable_b1_qty).map(|v| v.round_dp(4))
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
                                    b1_co_norm, s4_so.company, s4_so.header.vbeln
                                ),
                                rescue_plan: None,
                            });
                            continue;
                        };

                        // Compare unit prices directly when currencies match (even non-ISO like "US$");
                        // for cross-currency pairs, scale via fx_table.rate rounded to 4dp instead of
                        // minor_units() so zero-decimal currencies (e.g. JPY) never truncate fractional unit prices.
                        let comparable_b1_unit = if !ccy_mismatch {
                            Some(b1_unit_price)
                        } else {
                            match (b1_ccy, s4_ccy) {
                                (Some(bc), Some(sc)) if bc == sc => Some(b1_unit_price),
                                (Some(bc), Some(sc)) => {
                                    match snapshot.fx_table.rate(bc, sc, po.doc_date) {
                                        Ok(rate) => match b1_unit_price.checked_mul(rate) {
                                            Some(v) => Some(v.round_dp(4)),
                                            None => {
                                                anomalies.push(ShadowAnomaly {
                                                    code: "IC-PRICE-OVERFLOW".into(),
                                                    severity: AnomalySeverity::Critical,
                                                    category: AnomalyCategory::IntercompanyRekeyBreak,
                                                    entities: pair_entities.clone(),
                                                    record_id: format!("{pair_id}:{part}:PRICE_OVERFLOW"),
                                                    description: format!(
                                                        "Intercompany FX unit price overflow on '{part}' ({b1_unit_price} {bc} * {rate} -> {sc})"
                                                    ),
                                                    remediation: format!(
                                                        "Verify unit price and FX rate {bc}->{sc} for '{part}'"
                                                    ),
                                                    rescue_plan: None,
                                                });
                                                None
                                            }
                                        },
                                        Err(_) => {
                                            anomalies.push(ShadowAnomaly {
                                                code: "FX-MISSING-RATE".into(),
                                                severity: AnomalySeverity::Error,
                                                category: AnomalyCategory::IntercompanyRekeyBreak,
                                                entities: pair_entities.clone(),
                                                record_id: format!("{pair_id}:{part}:FX:{bc}->{sc}"),
                                                description: format!(
                                                    "Missing FX rate {bc} -> {sc} on {} while comparing intercompany unit price for '{part}' between B1 PO '{doc_num}' and S/4 SO '{}'",
                                                    po.doc_date, s4_so.header.vbeln
                                                ),
                                                remediation: format!(
                                                    "Load an authoritative {bc}/{sc} FX rate on or before {} into FxTable",
                                                    po.doc_date
                                                ),
                                                rescue_plan: None,
                                            });
                                            None
                                        }
                                    }
                                }
                                _ => None,
                            }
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
                                    b1_co_norm, s4_so.company, s4_so.header.vbeln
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
        if matched_s4_by_po.contains_key(&idx) {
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
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);

    // ---- 5A. S/4HANA Checks (aggregated across ALL S4Extracts so split extracts reconcile) ----
    if !snapshot.s4_extracts.is_empty() {
        // 5A.1 Unbalanced ACDOCA documents, fiscal-year keying, mixed BUDAT, RHCUR & blank RACCT checks
        type AcdocaDocKey = (CompanyCode, i32, String);
        let mut acdoca_by_doc: BTreeMap<AcdocaDocKey, Decimal> = BTreeMap::new();
        let mut acdoca_rhcur_by_doc: BTreeMap<AcdocaDocKey, BTreeSet<Currency>> = BTreeMap::new();
        let mut acdoca_budat_by_doc: BTreeMap<AcdocaDocKey, BTreeSet<NaiveDate>> = BTreeMap::new();
        let mut acdoca_bad_rhcur_docs: BTreeMap<AcdocaDocKey, BTreeSet<String>> = BTreeMap::new();
        let mut acdoca_blank_acct_docs: BTreeSet<AcdocaDocKey> = BTreeSet::new();
        let mut acdoca_inv_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut acdoca_grir_credits_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut acdoca_grir_debits_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut companies_with_acdoca: BTreeSet<CompanyCode> = BTreeSet::new();

        let mut acdoca_doc_overflows: BTreeSet<AcdocaDocKey> = BTreeSet::new();
        let mut acdoca_co_overflows: BTreeSet<CompanyCode> = BTreeSet::new();

        for s4 in &snapshot.s4_extracts {
            for row in &s4.acdoca {
                let co = normalize_company_code(&row.rbukrs);
                let year = row.budat.year();
                let belnr = row.belnr.trim().to_string();
                let doc_key: AcdocaDocKey = (co.clone(), year, belnr.clone());
                let declared_ccy = s4_ctx.declared_functional_currency(&co);
                let effective_ccy = declared_ccy.unwrap_or(Currency::USD);

                acdoca_budat_by_doc
                    .entry(doc_key.clone())
                    .or_default()
                    .insert(row.budat);

                let rhcur_raw = row.rhcur.trim();
                let rhcur_bad = if rhcur_raw.is_empty() {
                    acdoca_rhcur_by_doc
                        .entry(doc_key.clone())
                        .or_default()
                        .insert(effective_ccy);
                    false
                } else {
                    match Currency::new(rhcur_raw) {
                        Ok(parsed) => {
                            acdoca_rhcur_by_doc
                                .entry(doc_key.clone())
                                .or_default()
                                .insert(parsed);
                            if let Some(expected) = declared_ccy
                                && parsed != expected
                            {
                                acdoca_bad_rhcur_docs
                                    .entry(doc_key.clone())
                                    .or_default()
                                    .insert(parsed.as_str().to_string());
                                true
                            } else {
                                false
                            }
                        }
                        Err(_) => {
                            acdoca_bad_rhcur_docs
                                .entry(doc_key.clone())
                                .or_default()
                                .insert(rhcur_raw.to_string());
                            true
                        }
                    }
                };

                let mapped_acct = s4_ctx.map_account_with(&s4.account_map, &row.racct);
                if row.racct.trim().is_empty() && mapped_acct.as_str().is_empty() {
                    acdoca_blank_acct_docs.insert(doc_key.clone());
                }

                let doc_entry = acdoca_by_doc
                    .entry(doc_key.clone())
                    .or_insert(Decimal::ZERO);
                match doc_entry.checked_add(row.hsl) {
                    Some(sum) => *doc_entry = sum,
                    None => {
                        *doc_entry = doc_entry.saturating_add(row.hsl);
                        acdoca_doc_overflows.insert(doc_key);
                    }
                }

                // Exclude invalid/mismatched-RHCUR lines from company functional-currency GL totals.
                if rhcur_bad {
                    continue;
                }
                companies_with_acdoca.insert(co.clone());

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
        }

        for ((co, year, belnr), dates) in &acdoca_budat_by_doc {
            if dates.len() > 1 {
                let date_list: Vec<String> = dates.iter().map(|d| d.to_string()).collect();
                anomalies.push(ShadowAnomaly {
                    code: "GL-MIXED-POSTING-DATE".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("ACDOCA-DATE:{co}:{year}:{belnr}"),
                    description: format!(
                        "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) contains conflicting BUDAT posting dates [{}]",
                        date_list.join(", ")
                    ),
                    remediation: format!(
                        "Quarantine and separate corrupt ACDOCA document '{belnr}' in {co} ({year}) so every document carries a single posting date"
                    ),
                    rescue_plan: None,
                });
            }
        }

        for ((co, year, belnr), bad_ccys) in &acdoca_bad_rhcur_docs {
            let expected = s4_ctx.functional_currency(co);
            let bad_list: Vec<&str> = bad_ccys.iter().map(String::as_str).collect();
            anomalies.push(ShadowAnomaly {
                code: "GL-RHCUR-MISMATCH".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![co.clone()],
                record_id: format!("ACDOCA-RHCUR:{co}:{year}:{belnr}"),
                description: format!(
                    "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) uses invalid or non-functional RHCUR [{}] (expected {expected})",
                    bad_list.join(", ")
                ),
                remediation: format!(
                    "Quarantine ACDOCA document '{belnr}' in {co} ({year}) and re-export HSL in company functional currency {expected}"
                ),
                rescue_plan: None,
            });
        }

        for (co, year, belnr) in &acdoca_blank_acct_docs {
            anomalies.push(ShadowAnomaly {
                code: "GL-BLANK-ACCOUNT".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![co.clone()],
                record_id: format!("ACDOCA-ACCT:{co}:{year}:{belnr}"),
                description: format!(
                    "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) contains line(s) with blank RACCT G/L account"
                ),
                remediation: format!(
                    "Populate valid RACCT G/L accounts on ACDOCA document '{belnr}' in {co} ({year}) before posting"
                ),
                rescue_plan: None,
            });
        }

        for (co, year, belnr) in &acdoca_doc_overflows {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![co.clone()],
                record_id: format!("ACDOCA-OVF:{co}:{year}:{belnr}"),
                description: format!(
                    "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) overflowed Decimal arithmetic during balance summation"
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

        for ((co, year, belnr), net) in &acdoca_by_doc {
            let doc_key = (co.clone(), *year, belnr.clone());
            if acdoca_doc_overflows.contains(&doc_key) {
                continue;
            }
            let mixed_rhcur = acdoca_rhcur_by_doc
                .get(&doc_key)
                .is_some_and(|set| set.len() > 1);
            if !net.is_zero() || mixed_rhcur {
                let reason = if mixed_rhcur && !net.is_zero() {
                    format!(
                        "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) mixes multiple RHCUR currencies and is out of balance by {net}"
                    )
                } else if mixed_rhcur {
                    format!(
                        "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) mixes multiple RHCUR functional currencies within one document"
                    )
                } else {
                    format!(
                        "S/4 ACDOCA journal document '{belnr}' in {co} ({year}) is out of balance by {net} in functional currency"
                    )
                };
                anomalies.push(ShadowAnomaly {
                    code: "GL-UNBALANCED-DOC".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![co.clone()],
                    record_id: format!("ACDOCA:{co}:{year}:{belnr}"),
                    description: reason,
                    remediation: format!(
                        "Quarantine and reconcile incomplete ACDOCA extract for document '{belnr}' in {co}"
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 5A.2 MB51 cumulative movements vs MARD stock balances (across all S4Extracts)
        let mut mb51_qty: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
        let mut mb51_plants: BTreeSet<String> = BTreeSet::new();
        let mut mb51_unit_cost_accum: BTreeMap<(String, String), Mb51AuditStats> = BTreeMap::new();
        let mut mb51_mat_cost_accum: BTreeMap<(String, Currency), Mb51AuditStats> = BTreeMap::new();
        let mut mb51_po_101_gross_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut mb51_po_102_rev_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut fx_missing_reported: BTreeSet<(CompanyCode, Currency, Currency, NaiveDate)> =
            BTreeSet::new();
        let mut invalid_ccy_reported: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
        let mut companies_with_missing_fx: BTreeSet<CompanyCode> = BTreeSet::new();
        let mut mb51_overflow_reported: BTreeSet<String> = BTreeSet::new();

        for s4 in &snapshot.s4_extracts {
            for m in &s4.mb51 {
                let werks = m.werks.trim().to_string();
                let lgort = m.lgort.trim().to_string();
                let matnr = m.matnr.trim().to_string();
                let co = s4_ctx.resolve_company_for_plant(&werks);
                let func_ccy = s4_ctx.functional_currency(&co);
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

                let Some(amt_func) = convert_amount_to_currency(
                    m.dmbtr.abs(),
                    row_ccy,
                    func_ccy,
                    m.budat,
                    &snapshot.fx_table,
                ) else {
                    companies_with_missing_fx.insert(co.clone());
                    if fx_missing_reported.insert((co.clone(), row_ccy, func_ccy, m.budat)) {
                        anomalies.push(ShadowAnomaly {
                            code: "FX-MISSING-RATE".into(),
                            severity: AnomalySeverity::Error,
                            category: AnomalyCategory::GrIrAndInventoryGlBreak,
                            entities: vec![co.clone()],
                            record_id: format!("FX:{co}:{row_ccy}->{func_ccy}:{}", m.budat),
                            description: format!(
                                "Missing FX rate {row_ccy} -> {func_ccy} on {} while valuing MB51 document '{}' ('{matnr}' in '{werks}')",
                                m.budat, m.mblnr
                            ),
                            remediation: format!(
                                "Load an authoritative {row_ccy}/{func_ccy} FX rate on or before {} into FxTable",
                                m.budat
                            ),
                            rescue_plan: None,
                        });
                    }
                    continue;
                };
                let qty_abs = m.menge.abs();
                let dir = m.direction_sign();
                // Include 511 FOC receipts (qty > 0, amt == 0) and MR21 revaluations (qty == 0, amt > 0).
                if qty_abs > Decimal::ZERO || amt_func > Decimal::ZERO {
                    let ok_plant = mb51_unit_cost_accum
                        .entry((werks.clone(), matnr.clone()))
                        .or_default()
                        .record_checked(amt_func, qty_abs, dir);
                    if !ok_plant {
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

                    mb51_mat_cost_accum
                        .entry((matnr.clone(), func_ccy))
                        .or_default()
                        .record_checked(amt_func, qty_abs, dir);
                }

                if m.is_po_gr_movement() {
                    if dir > 0 {
                        let e = mb51_po_101_gross_by_co.entry(co).or_insert(Decimal::ZERO);
                        *e = e.saturating_add(amt_func);
                    } else {
                        let e = mb51_po_102_rev_by_co.entry(co).or_insert(Decimal::ZERO);
                        *e = e.saturating_add(amt_func);
                    }
                }
            }
        }

        let mut mard_qty: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
        for s4 in &snapshot.s4_extracts {
            for m in &s4.mard {
                let key = (
                    m.werks.trim().to_string(),
                    m.lgort.trim().to_string(),
                    m.matnr.trim().to_string(),
                );
                let co = s4_ctx.resolve_company_for_plant(&key.0);
                if m.labst < Decimal::ZERO || m.insme < Decimal::ZERO || m.speme < Decimal::ZERO {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-NEGATIVE-STOCK".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("MARD-NEG:{}:{}:{}", key.0, key.1, key.2),
                        description: format!(
                            "S/4 MARD stock balance for '{}' at {}/{} contains negative stock (LABST={}, INSME={}, SPEME={})",
                            key.2, key.0, key.1, m.labst, m.insme, m.speme
                        ),
                        remediation: format!(
                            "Reconcile negative physical stock for '{}' at {}/{} before inventory federation",
                            key.2, key.0, key.1
                        ),
                        rescue_plan: None,
                    });
                }
                let entry = mard_qty.entry(key.clone()).or_insert(Decimal::ZERO);
                match m.checked_total_stock().ok().and_then(|t| entry.checked_add(t)) {
                    Some(sum) => *entry = sum,
                    None => {
                        *entry = entry.saturating_add(m.total_stock());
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
                let co = s4_ctx.resolve_company_for_plant(&key.0);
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
        let mut ekko_map: BTreeMap<String, Currency> = BTreeMap::new();
        for s4 in &snapshot.s4_extracts {
            for h in &s4.ekko {
                if let Ok(c) = Currency::new(&h.waers) {
                    ekko_map.entry(h.ebeln.trim().to_string()).or_insert(c);
                }
            }
        }
        let mut ekpo_price_by_mat: BTreeMap<String, (Decimal, Currency)> = BTreeMap::new();
        for s4 in &snapshot.s4_extracts {
            for line in &s4.ekpo {
                if line.netpr > Decimal::ZERO {
                    let ccy = ekko_map
                        .get(line.ebeln.trim())
                        .copied()
                        .unwrap_or(Currency::USD);
                    ekpo_price_by_mat
                        .entry(line.matnr.trim().to_string())
                        .or_insert((line.netpr, ccy));
                }
            }
        }

        let mut mbew_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut mbew_keys: BTreeSet<(String, String)> = BTreeSet::new();
        for s4 in &snapshot.s4_extracts {
            for mbew in &s4.mbew {
                let bwkey = mbew.bwkey.trim().to_string();
                let matnr = mbew.matnr.trim().to_string();
                let co = s4_ctx.resolve_company_for_plant(&bwkey);
                let func_ccy = s4_ctx.functional_currency(&co);
                mbew_keys.insert((bwkey.clone(), matnr.clone()));

                let mbew_ccy = if mbew.waers.trim().is_empty() {
                    func_ccy
                } else {
                    match Currency::new(mbew.waers.trim()) {
                        Ok(c) => c,
                        Err(_) => {
                            companies_with_missing_fx.insert(co.clone());
                            let raw_w = mbew.waers.trim().to_string();
                            if invalid_ccy_reported.insert((co.clone(), raw_w.clone())) {
                                anomalies.push(ShadowAnomaly {
                                    code: "FX-MISSING-RATE".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                                    entities: vec![co.clone()],
                                    record_id: format!("FX:{co}:{raw_w}->{func_ccy}:{}", snapshot.as_of_date),
                                    description: format!(
                                        "Invalid MBEW currency '{raw_w}' for '{matnr}' in '{bwkey}' (company {co} functional currency {func_ccy})"
                                    ),
                                    remediation: format!(
                                        "Correct MBEW.WAERS for '{matnr}' in '{bwkey}' to a valid ISO currency code"
                                    ),
                                    rescue_plan: None,
                                });
                            }
                            continue;
                        }
                    }
                };

                let fx_rate = if mbew_ccy == func_ccy {
                    Decimal::ONE
                } else {
                    match snapshot
                        .fx_table
                        .rate(mbew_ccy, func_ccy, snapshot.as_of_date)
                    {
                        Ok(r) => r,
                        Err(_) => {
                            companies_with_missing_fx.insert(co.clone());
                            if fx_missing_reported.insert((
                                co.clone(),
                                mbew_ccy,
                                func_ccy,
                                snapshot.as_of_date,
                            )) {
                                anomalies.push(ShadowAnomaly {
                                    code: "FX-MISSING-RATE".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                                    entities: vec![co.clone()],
                                    record_id: format!(
                                        "FX:{co}:{mbew_ccy}->{func_ccy}:{}",
                                        snapshot.as_of_date
                                    ),
                                    description: format!(
                                        "Missing FX rate {mbew_ccy} -> {func_ccy} on {} while valuing MBEW stock '{matnr}' in '{bwkey}'",
                                        snapshot.as_of_date
                                    ),
                                    remediation: format!(
                                        "Load an authoritative {mbew_ccy}/{func_ccy} FX rate on or before {} into FxTable",
                                        snapshot.as_of_date
                                    ),
                                    rescue_plan: None,
                                });
                            }
                            continue;
                        }
                    }
                };

                let raw_val = if !mbew.salk3.is_zero() {
                    Some(mbew.salk3)
                } else {
                    mbew.checked_effective_unit_price()
                        .ok()
                        .and_then(|unit_p| mbew.lbkum.checked_mul(unit_p))
                };
                let val_func = raw_val.and_then(|v| {
                    if mbew_ccy == func_ccy {
                        Some(v)
                    } else {
                        v.checked_mul(fx_rate)
                            .map(|c| c.round_dp(func_ccy.minor_units()))
                    }
                });
                match val_func.and_then(|v| {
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
                            record_id: format!("MBEW-OVF:{bwkey}:{matnr}"),
                            description: format!(
                                "S/4 MBEW valuation arithmetic overflow for '{matnr}' in '{bwkey}'"
                            ),
                            remediation: format!(
                                "Verify MBEW STPRS/VERPR/PEINH/LBKUM/SALK3 fields for '{matnr}' in '{bwkey}' before GL reconciliation"
                            ),
                            rescue_plan: None,
                        });
                    }
                }
            }
        }

        let mut subledger_inv_by_co: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        for ((werks, _lgort, matnr), qty) in &mard_qty {
            let co = s4_ctx.resolve_company_for_plant(werks);
            // Skip MARD valuation ONLY for (plant, material) pairs already valued by MBEW.
            if mbew_keys.contains(&(werks.clone(), matnr.clone())) {
                continue;
            }
            let func_ccy = s4_ctx.functional_currency(&co);
            let mut missing_fx = false;
            let unit_cost_opt = if let Some(stats) =
                mb51_unit_cost_accum.get(&(werks.clone(), matnr.clone()))
                && let Some(uc_opt) = stats.effective_unit_cost()
            {
                uc_opt
            } else if let Some(stats) = mb51_mat_cost_accum.get(&(matnr.clone(), func_ccy))
                && let Some(uc_opt) = stats.effective_unit_cost()
            {
                uc_opt
            } else if let Some((src_ccy, uc_opt)) = mb51_mat_cost_accum
                .iter()
                .filter(|((gm, _), _)| gm == matnr)
                .find_map(|((_, sc), stats)| stats.effective_unit_cost().map(|uc| (*sc, uc)))
            {
                match uc_opt {
                    None => None,
                    Some(uc_src) => match snapshot.fx_table.rate(src_ccy, func_ccy, snapshot.as_of_date) {
                        Ok(rate) => uc_src.checked_mul(rate),
                        Err(_) => {
                            missing_fx = true;
                            companies_with_missing_fx.insert(co.clone());
                            if fx_missing_reported.insert((
                                co.clone(),
                                src_ccy,
                                func_ccy,
                                snapshot.as_of_date,
                            )) {
                                anomalies.push(ShadowAnomaly {
                                    code: "FX-MISSING-RATE".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                                    entities: vec![co.clone()],
                                    record_id: format!(
                                        "FX:{co}:{src_ccy}->{func_ccy}:{}",
                                        snapshot.as_of_date
                                    ),
                                    description: format!(
                                        "Missing FX rate {src_ccy} -> {func_ccy} on {} while valuing MARD stock '{matnr}' in '{werks}' from cross-entity MB51 cost",
                                        snapshot.as_of_date
                                    ),
                                    remediation: format!(
                                        "Load an authoritative {src_ccy}/{func_ccy} FX rate on or before {} into FxTable",
                                        snapshot.as_of_date
                                    ),
                                    rescue_plan: None,
                                });
                            }
                            Some(Decimal::ZERO)
                        }
                    },
                }
            } else if let Some((netpr, po_ccy)) = ekpo_price_by_mat.get(matnr) {
                if *po_ccy == func_ccy {
                    Some(*netpr)
                } else {
                    match snapshot.fx_table.rate(*po_ccy, func_ccy, snapshot.as_of_date) {
                        Ok(rate) => netpr.checked_mul(rate),
                        Err(_) => {
                            missing_fx = true;
                            companies_with_missing_fx.insert(co.clone());
                            if fx_missing_reported.insert((
                                co.clone(),
                                *po_ccy,
                                func_ccy,
                                snapshot.as_of_date,
                            )) {
                                anomalies.push(ShadowAnomaly {
                                    code: "FX-MISSING-RATE".into(),
                                    severity: AnomalySeverity::Error,
                                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                                    entities: vec![co.clone()],
                                    record_id: format!(
                                        "FX:{co}:{po_ccy}->{func_ccy}:{}",
                                        snapshot.as_of_date
                                    ),
                                    description: format!(
                                        "Missing FX rate {po_ccy} -> {func_ccy} on {} while valuing MARD stock '{matnr}' in '{werks}' from EKPO price",
                                        snapshot.as_of_date
                                    ),
                                    remediation: format!(
                                        "Load an authoritative {po_ccy}/{func_ccy} FX rate on or before {} into FxTable",
                                        snapshot.as_of_date
                                    ),
                                    rescue_plan: None,
                                });
                            }
                            Some(Decimal::ZERO)
                        }
                    }
                }
            } else {
                Some(Decimal::ZERO)
            };
            if missing_fx {
                continue;
            }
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
        // Add MBEW totals onto MARD totals for materials without MBEW rows (never overwrite!).
        for (co, val) in mbew_by_co {
            match subledger_inv_by_co
                .get(&co)
                .copied()
                .unwrap_or(Decimal::ZERO)
                .checked_add(val)
            {
                Some(sum) => {
                    subledger_inv_by_co.insert(co, sum);
                }
                None => {
                    anomalies.push(ShadowAnomaly {
                        code: "INV-VALUATION-OVERFLOW".into(),
                        severity: AnomalySeverity::Critical,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("MBEW-CO-OVF:{co}"),
                        description: format!(
                            "S/4 combined MBEW + MARD subledger valuation overflow in {co}"
                        ),
                        remediation: format!(
                            "Verify MBEW and MARD stock valuations in {co} before GL reconciliation"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        for co in &companies_with_acdoca {
            let subledger_val = subledger_inv_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let gl_val = acdoca_inv_by_co.get(co).copied().unwrap_or(Decimal::ZERO);
            let has_stock_subledger = subledger_inv_by_co.contains_key(co);
            let variance = subledger_val.saturating_sub(gl_val);
            if has_stock_subledger
                && !companies_with_missing_fx.contains(co)
                && !acdoca_co_overflows.contains(co)
                && variance.abs() > cfg.valuation_tolerance
            {
                let func_ccy = s4_ctx.functional_currency(co);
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

            // 5A.4 GR/IR Clearing (2110) Checks (guarded against missing FX and GL arithmetic overflows)
            if companies_with_missing_fx.contains(co) || acdoca_co_overflows.contains(co) {
                continue;
            }
            let grir_credits = acdoca_grir_credits_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let grir_debits = acdoca_grir_debits_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_grir_liability = grir_credits.saturating_sub(grir_debits);
            let func_ccy = s4_ctx.functional_currency(co);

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

            // Reconcile net GR/IR liability against net PO GR (101 - 102) so MR8M invoice reversals
            // (which add offsetting MIRO debit + MR8M credit to gross 2110 totals) never false-positive.
            let mb51_po_101 = mb51_po_101_gross_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let mb51_po_102 = mb51_po_102_rev_by_co
                .get(co)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_mb51_po_gr = mb51_po_101.saturating_sub(mb51_po_102);

            if mb51_po_101 > Decimal::ZERO || mb51_po_102 > Decimal::ZERO {
                if net_grir_liability > net_mb51_po_gr.saturating_add(cfg.valuation_tolerance) {
                    let excess = net_grir_liability.saturating_sub(net_mb51_po_gr);
                    anomalies.push(ShadowAnomaly {
                        code: "INV-GRIR-BREAK".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("GRIR-MB51:{co}:2110"),
                        description: format!(
                            "S/4 ACDOCA net GR/IR 2110 liability ({net_grir_liability} {func_ccy}) exceeds net MB51 PO Goods Receipts ({net_mb51_po_gr} {func_ccy}) in {co} (excess={excess})"
                        ),
                        remediation: format!(
                            "Reconcile unbacked GR/IR credits or unposted 102 reversals in {co} between MB51 and ACDOCA account 2110"
                        ),
                        rescue_plan: None,
                    });
                } else if grir_credits.saturating_add(cfg.valuation_tolerance) < mb51_po_101 {
                    let diff = mb51_po_101.saturating_sub(grir_credits);
                    anomalies.push(ShadowAnomaly {
                        code: "INV-GRIR-BREAK".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("GRIR-MB51:{co}:2110"),
                        description: format!(
                            "S/4 MB51 PO Goods Receipts ({mb51_po_101} {func_ccy}) exceed ACDOCA GR/IR 2110 credits ({grir_credits} {func_ccy}) in {co} (shortfall={diff})"
                        ),
                        remediation: format!(
                            "Reconcile unposted GR/IR accruals in {co} between MB51 (101) and ACDOCA account 2110"
                        ),
                        rescue_plan: None,
                    });
                }
                if mb51_po_102 > Decimal::ZERO
                    && grir_debits.saturating_add(cfg.valuation_tolerance) < mb51_po_102
                {
                    let shortfall = mb51_po_102.saturating_sub(grir_debits);
                    anomalies.push(ShadowAnomaly {
                        code: "INV-GRIR-BREAK".into(),
                        severity: AnomalySeverity::Error,
                        category: AnomalyCategory::GrIrAndInventoryGlBreak,
                        entities: vec![co.clone()],
                        record_id: format!("GRIR-MB51-REV:{co}:2110"),
                        description: format!(
                            "S/4 MB51 PO Goods Receipt reversals ({mb51_po_102} {func_ccy}) exceed ACDOCA GR/IR 2110 debits ({grir_debits} {func_ccy}) in {co} (shortfall={shortfall})"
                        ),
                        remediation: format!(
                            "Reconcile unposted 102 GR reversals in {co} against ACDOCA GR/IR account 2110"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }
    }

    // ---- 5B. SAP Business One Checks ----
    for b1 in &snapshot.b1_extracts {
        let b1_co = normalize_company_code(b1.company_code.as_str());
        // 5B.1 Unbalanced OJDT/JDT1 transactions (exact zero balance + non-negative storno + blank account)
        let mut jdt_balance_by_trans: BTreeMap<u64, (Decimal, Decimal)> = BTreeMap::new();
        let mut jdt_has_negative_line: BTreeSet<u64> = BTreeSet::new();
        let mut b1_blank_acct_trans: BTreeSet<u64> = BTreeSet::new();
        let mut b1_jdt_overflows: BTreeSet<u64> = BTreeSet::new();
        let mut b1_gl_inv = Decimal::ZERO;
        let mut b1_grir_debit = Decimal::ZERO;
        let mut b1_grir_credit = Decimal::ZERO;
        let mut b1_gl_overflow = false;

        for line in &b1.jdt1 {
            if line.debit < Decimal::ZERO
                || line.credit < Decimal::ZERO
                || line.fc_debit < Decimal::ZERO
                || line.fc_credit < Decimal::ZERO
            {
                jdt_has_negative_line.insert(line.trans_id);
            }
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
            if line.account.trim().is_empty() && mapped.as_str().is_empty() {
                b1_blank_acct_trans.insert(line.trans_id);
            }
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

        for trans_id in &b1_blank_acct_trans {
            anomalies.push(ShadowAnomaly {
                code: "GL-BLANK-ACCOUNT".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1_co.clone()],
                record_id: format!("OJDT-ACCT:{b1_co}:{trans_id}"),
                description: format!(
                    "B1 journal entry TransId={trans_id} in {b1_co} contains line(s) with blank JDT1.Account"
                ),
                remediation: format!(
                    "Populate valid G/L Account codes on B1 JDT1 TransId={trans_id} in {b1_co} before posting"
                ),
                rescue_plan: None,
            });
        }

        for trans_id in &b1_jdt_overflows {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1_co.clone()],
                record_id: format!("OJDT-OVF:{b1_co}:{trans_id}"),
                description: format!(
                    "B1 journal entry TransId={trans_id} in {b1_co} overflowed Decimal arithmetic during balance summation"
                ),
                remediation: format!(
                    "Audit corrupt Debit/Credit line amounts on B1 JDT1 TransId={trans_id} in {b1_co}"
                ),
                rescue_plan: None,
            });
        }
        if b1_gl_overflow {
            anomalies.push(ShadowAnomaly {
                code: "GL-AMOUNT-OVERFLOW".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1_co.clone()],
                record_id: format!("OJDT-CO-OVF:{b1_co}"),
                description: format!(
                    "B1 OJDT/JDT1 inventory or GR/IR summation overflowed Decimal arithmetic in {b1_co}"
                ),
                remediation: format!(
                    "Audit extreme Debit/Credit amounts on inventory/GR-IR accounts in {b1_co}"
                ),
                rescue_plan: None,
            });
        }

        for (trans_id, (d, c)) in &jdt_balance_by_trans {
            if b1_jdt_overflows.contains(trans_id) {
                continue;
            }
            let has_neg = jdt_has_negative_line.contains(trans_id);
            if d != c || has_neg {
                let desc = if has_neg && d != c {
                    format!(
                        "B1 journal entry TransId={trans_id} in {b1_co} contains negative storno amounts and is out of balance (Debit={d} vs Credit={c})"
                    )
                } else if has_neg {
                    format!(
                        "B1 journal entry TransId={trans_id} in {b1_co} contains negative debit/credit storno lines rejected by canonical GL validation"
                    )
                } else {
                    format!(
                        "B1 journal entry TransId={trans_id} in {b1_co} is out of balance (Debit={d} vs Credit={c})"
                    )
                };
                anomalies.push(ShadowAnomaly {
                    code: "GL-UNBALANCED-DOC".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![b1_co.clone()],
                    record_id: format!("OJDT:{b1_co}:{trans_id}"),
                    description: desc,
                    remediation: format!(
                        "Re-export or correct unbalanced/negative-storno B1 OJDT/JDT1 transaction {trans_id} in {b1_co}"
                    ),
                    rescue_plan: None,
                });
            }
        }

        // 5B.2 OIGN/OIGE cumulative movements vs OITW balances
        let has_b1_movements = !b1.oign.is_empty() || !b1.oige.is_empty();
        let mut b1_mov_qty: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        for gr in &b1.oign {
            if gr.quantity < Decimal::ZERO {
                anomalies.push(ShadowAnomaly {
                    code: "INV-INVALID-MOVEMENT-QTY".into(),
                    severity: AnomalySeverity::Error,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![b1_co.clone()],
                    record_id: format!(
                        "OIGN-QTY:{b1_co}:{}:{}",
                        gr.doc_num.trim(),
                        gr.item_code.trim()
                    ),
                    description: format!(
                        "B1 OIGN Goods Receipt '{}' for '{}' in {b1_co} has negative quantity {}",
                        gr.doc_num.trim(),
                        gr.item_code.trim(),
                        gr.quantity
                    ),
                    remediation: format!(
                        "Correct negative OIGN quantity on '{}' or post as OIGE Goods Issue in {b1_co}",
                        gr.doc_num.trim()
                    ),
                    rescue_plan: None,
                });
                continue;
            }
            let entry = b1_mov_qty
                .entry((gr.whs_code.trim().to_string(), gr.item_code.trim().to_string()))
                .or_insert(Decimal::ZERO);
            *entry = entry.saturating_add(gr.quantity);
        }
        for gi in &b1.oige {
            // OIGE always represents a goods issue; use `.abs()` so signed negative exports
            // (e.g. Quantity=-10) still decrease stock instead of adding stock.
            let entry = b1_mov_qty
                .entry((gi.whs_code.trim().to_string(), gi.item_code.trim().to_string()))
                .or_insert(Decimal::ZERO);
            *entry = entry.saturating_sub(gi.quantity.abs());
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
            if w.on_hand < Decimal::ZERO || w.is_commited < Decimal::ZERO {
                anomalies.push(ShadowAnomaly {
                    code: "INV-NEGATIVE-STOCK".into(),
                    severity: AnomalySeverity::Critical,
                    category: AnomalyCategory::GrIrAndInventoryGlBreak,
                    entities: vec![b1_co.clone()],
                    record_id: format!("OITW-NEG:{b1_co}:{whs}:{item}"),
                    description: format!(
                        "B1 OITW warehouse balance for '{item}' in {b1_co}/{whs} contains negative stock (OnHand={}, IsCommited={})",
                        w.on_hand, w.is_commited
                    ),
                    remediation: format!(
                        "Reconcile negative OITW stock for '{item}' in {b1_co}/{whs} before federation"
                    ),
                    rescue_plan: None,
                });
            }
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
                    entities: vec![b1_co.clone()],
                    record_id: format!("OITW-OVF:{b1_co}:{item}"),
                    description: format!(
                        "B1 OITW inventory valuation overflow for '{item}' in {b1_co}"
                    ),
                    remediation: format!("Verify OITW OnHand/AvgPrice for '{item}' in {b1_co}"),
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
                        entities: vec![b1_co.clone()],
                        record_id: format!("OIGN-OITW:{b1_co}:{}:{}", key.0, key.1),
                        description: format!(
                            "B1 OIGN/OIGE cumulative net movements ({net_mov}) disagree with OITW.OnHand ({bal}) for '{}' in {b1_co}/{} (delta={delta})",
                            key.1, key.0
                        ),
                        remediation: format!(
                            "Audit unrecorded inventory adjustments/deliveries for '{}' in {b1_co} warehouse '{}'",
                            key.1, key.0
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
                        entities: vec![b1_co.clone()],
                        record_id: format!("OITM-OITW:{b1_co}:{code}"),
                        description: format!(
                            "B1 OITM.OnHand ({}) disagrees with sum of OITW warehouse balances ({sum_wh}) for '{code}' in {b1_co}",
                            item.on_hand
                        ),
                        remediation: format!(
                            "Run SAP B1 Restore Item Balances utility for '{code}' in {b1_co}"
                        ),
                        rescue_plan: None,
                    });
                }
            }
        }

        // 5B.4 B1 Subledger Inventory Valuation vs OJDT/JDT1 Inventory GL
        let b1_inv_variance = b1_subledger_val.saturating_sub(b1_gl_inv);
        if !b1_gl_overflow
            && !b1.jdt1.is_empty()
            && !b1.oitw.is_empty()
            && b1_inv_variance.abs() > cfg.valuation_tolerance
        {
            let variance = b1_inv_variance;
            anomalies.push(ShadowAnomaly {
                code: "INV-SUBLEDGER-GL-BREAK".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1_co.clone()],
                record_id: format!("INV-GL:{b1_co}"),
                description: format!(
                    "B1 inventory subledger valuation ({b1_subledger_val} {}) disagrees with OJDT/JDT1 inventory accounts ({b1_gl_inv} {}) in {b1_co} (variance={variance})",
                    b1.functional_currency, b1.functional_currency
                ),
                remediation: format!(
                    "Run B1 Inventory Audit Report vs Trial Balance in {b1_co} to clear manual GL journal postings against inventory accounts"
                ),
                rescue_plan: None,
            });
        }

        // 5B.5 B1 GR/IR Clearing abnormal debit balance
        let b1_over_debited = b1_grir_debit.saturating_sub(b1_grir_credit);
        if !b1_gl_overflow && b1_over_debited > cfg.valuation_tolerance {
            let over_debited = b1_over_debited;
            anomalies.push(ShadowAnomaly {
                code: "INV-GRIR-BREAK".into(),
                severity: AnomalySeverity::Critical,
                category: AnomalyCategory::GrIrAndInventoryGlBreak,
                entities: vec![b1_co.clone()],
                record_id: format!("GRIR:{b1_co}:2110"),
                description: format!(
                    "B1 GR/IR allocation clearing account 2110 in {b1_co} has abnormal net DEBIT balance of {over_debited} {}",
                    b1.functional_currency
                ),
                remediation: format!(
                    "Reconcile B1 A/P invoices posted ahead of Goods Receipt POs in {b1_co}"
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
    let s4_ctx = S4LandscapeContext::from_extracts(&snapshot.s4_extracts);

    // Index MARC safety stock (clamped non-negative; MD-NEGATIVE-SAFETY-STOCK is emitted in Detector 1)
    // and planned delivery days by (plant, matnr).
    let mut marc_info: BTreeMap<(String, String), (Decimal, u32)> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
        for marc in &s4.marc {
            marc_info.insert(
                (marc.werks.trim().to_string(), marc.matnr.trim().to_string()),
                (marc.eisbe.max(Decimal::ZERO), marc.plifz),
            );
        }
    }

    // Build global S/4 unrestricted donor pool per canonical PartId across ALL S4Extracts.
    let mut mard_unrestricted: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    for s4 in &snapshot.s4_extracts {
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
    }

    let mut donors_by_part: BTreeMap<String, Vec<S4DonorSlot>> = BTreeMap::new();
    let mut plant_total_unrestricted: BTreeMap<(CompanyCode, PlantId, String), Decimal> =
        BTreeMap::new();
    let mut plant_safety_stock: BTreeMap<(CompanyCode, PlantId, String), Decimal> = BTreeMap::new();
    for ((werks, lgort, matnr), labst) in mard_unrestricted {
        let co = s4_ctx.resolve_company_for_plant(&werks);
        let plant = PlantId::from(werks.clone());
        let (eisbe_raw, plifz_raw) = marc_info
            .get(&(werks.clone(), matnr.clone()))
            .copied()
            .unwrap_or((Decimal::ZERO, 5));
        let lead_days = if plifz_raw == 0 { 5 } else { plifz_raw };
        let unit = mara_index
            .get(&matnr)
            .and_then(|m| Unit::parse(&m.meins).ok())
            .unwrap_or(Unit::Ea);

        let pt_key = (co.clone(), plant.clone(), matnr.clone());
        let tot = plant_total_unrestricted
            .entry(pt_key.clone())
            .or_insert(Decimal::ZERO);
        *tot = tot.saturating_add(labst);
        plant_safety_stock
            .entry(pt_key)
            .or_insert(eisbe_raw.max(Decimal::ZERO));

        donors_by_part.entry(matnr).or_default().push(S4DonorSlot {
            company: co,
            plant,
            lgort: StorageLocation::from(lgort),
            unit,
            remaining_qty: labst,
            safety_stock: eisbe_raw.max(Decimal::ZERO),
            lead_days,
        });
    }

    let plant_excess: BTreeMap<(CompanyCode, PlantId, String), Decimal> = plant_total_unrestricted
        .iter()
        .map(|(pt_key, total)| {
            let eisbe = plant_safety_stock
                .get(pt_key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            (pt_key.clone(), total.saturating_sub(eisbe).max(Decimal::ZERO))
        })
        .collect();

    // Sort donors deterministically: highest plant excess above safety stock first,
    // then largest storage-location slot, then shortest lead time.
    for (matnr, slots) in &mut donors_by_part {
        slots.sort_by(|a, b| {
            let ex_a = plant_excess
                .get(&(a.company.clone(), a.plant.clone(), matnr.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let ex_b = plant_excess
                .get(&(b.company.clone(), b.plant.clone(), matnr.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            ex_b.cmp(&ex_a)
                .then_with(|| b.remaining_qty.cmp(&a.remaining_qty))
                .then_with(|| a.lead_days.cmp(&b.lead_days))
                .then_with(|| a.company.cmp(&b.company))
                .then_with(|| a.plant.cmp(&b.plant))
                .then_with(|| a.lgort.cmp(&b.lgort))
        });
    }

    for b1 in &snapshot.b1_extracts {
        let b1_co = normalize_company_code(b1.company_code.as_str());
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
            let mut legs: Vec<RescueTransferLeg> = Vec::new();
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
                for slot_idx in 0..donors.len() {
                    if still_needed <= snapshot.config.qty_tolerance {
                        break;
                    }
                    let transferable_in_donor_unit = if respect_safety {
                        let slot = &donors[slot_idx];
                        let eisbe = slot.safety_stock.max(Decimal::ZERO);
                        if eisbe.is_zero() {
                            slot.remaining_qty.max(Decimal::ZERO)
                        } else {
                            let other_plant_qty = donors
                                .iter()
                                .enumerate()
                                .filter(|&(j, s)| {
                                    j != slot_idx
                                        && s.company == slot.company
                                        && s.plant == slot.plant
                                })
                                .fold(Decimal::ZERO, |acc, (_, s)| {
                                    acc.saturating_add(s.remaining_qty.max(Decimal::ZERO))
                                });
                            let needed_floor = eisbe.saturating_sub(other_plant_qty);
                            slot.remaining_qty
                                .saturating_sub(needed_floor)
                                .max(Decimal::ZERO)
                        }
                    } else {
                        donors[slot_idx].remaining_qty.max(Decimal::ZERO)
                    };
                    if transferable_in_donor_unit <= snapshot.config.qty_tolerance {
                        continue;
                    }
                    let slot = &mut donors[slot_idx];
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

                    let donor_before = slot.remaining_qty;
                    slot.remaining_qty = slot
                        .remaining_qty
                        .saturating_sub(take_in_donor_unit.value)
                        .max(Decimal::ZERO);
                    still_needed = still_needed
                        .saturating_sub(take_in_demand_unit)
                        .max(Decimal::ZERO);
                    donor_entities.insert(slot.company.clone());

                    if let Some(existing_leg) = legs.iter_mut().find(|l| {
                        l.from_company == slot.company
                            && l.from_plant == slot.plant
                            && l.from_storage_location == slot.lgort
                    }) {
                        existing_leg.transfer_qty = existing_leg
                            .transfer_qty
                            .saturating_add(take_in_demand_unit);
                    } else {
                        legs.push(RescueTransferLeg {
                            from_company: slot.company.clone(),
                            from_plant: slot.plant.clone(),
                            from_storage_location: slot.lgort.clone(),
                            to_company: b1_co.clone(),
                            to_plant: b1.plant_id.clone(),
                            to_warehouse: StorageLocation::from(line.whs_code.trim()),
                            canonical_part_id: PartId::from(canon_part.as_str()),
                            b1_item_code: item_code.clone(),
                            transfer_qty: take_in_demand_unit,
                            unit: demand_unit,
                            donor_unrestricted_before: donor_before,
                            donor_safety_stock: slot.safety_stock,
                            estimated_lead_days: slot.lead_days,
                        });
                    }
                }
            }

            if legs.is_empty() {
                continue;
            }

            let rescued_qty = shortfall.saturating_sub(still_needed).max(Decimal::ZERO);
            let plan = RescueTransferPlan {
                b1_entity: b1_co.clone(),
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

            let mut entities = vec![b1_co.clone()];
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
                record_id: format!("ORDR:{b1_co}:{}:{item_code}", hdr.doc_num),
                description: format!(
                    "Blind regional B1 stockout on {b1_co} ORDR '{}' (customer '{}') for '{}' (corp '{}'): demanded {demanded} {}, local OITW available {local_alloc} {}, shortfall {shortfall} {}, while core S/4 holds {rescued_qty} {} transferable unrestricted stock",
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

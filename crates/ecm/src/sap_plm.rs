//! SAP S/4HANA Engineering PLM extensions: `AENR`/`AEOI` cutover blast-radius analysis linked
//! to 3D [`GeometryDelta`] and live `AFKO`/`RESB`, `DRAW`/`DRAD`/`DRAT` DMS document links,
//! `KLAH`/`KSSK`/`CABN`/`AUSP` classification profiles, plant material status (`T141`/`MMSTA`),
//! and cross-plant `MARC.REVLV` drift detection.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Currency, ErpError, ErpResult, Money, PartId, PlantId};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::blast_radius::{
    DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3, GeometryDelta, ManufacturingProcessKind,
    SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON,
};
use crate::revisions::compare_serial;

/// Canonical error code emitted when a production order scheduled on/after `AENR.DATUV` still
/// carries an old revision or stale `RESB` component reservations.
pub const ECM_STALE_ORDER_REV_CODE: &str = "ECM-STALE-ORDER-REV";

/// Canonical error code emitted when plants diverge on `MARC.REVLV` for the same material.
pub const PLM_CROSS_PLANT_REVLV_DRIFT_CODE: &str = "PLM-CROSS-PLANT-REVLV-DRIFT";

// ============================================================================
// 1. AENR / AEOI Cutover Blast-Radius Analyzer (3D GeometryDelta + AFKO/RESB)
// ============================================================================

/// Severity for PLM / ECM audit findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlmFindingSeverity {
    Info,
    Warning,
    Error,
}

/// Structured PLM audit finding emitted by ECM cutover or cross-plant revision checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlmAuditFinding {
    pub code: String,
    pub severity: PlmFindingSeverity,
    pub object_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub message: String,
}

/// SAP `AENR` Engineering Change Master header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AenrChangeMaster {
    /// Change number (`AENR.AENNR`, e.g. `"5000000412"`).
    pub aennr: String,
    /// Valid-from cutover date (`AENR.DATUV`, e.g. `2026-07-01`).
    pub datuv: NaiveDate,
    /// Change status (`AENR.AENST`, e.g. `"01"` Active).
    pub aenst: String,
    /// Release key (`AENR.RLKEY == 'X'`).
    pub rlkey: bool,
    pub description: String,
    pub primary_part_id: PartId,
    pub plant: PlantId,
    pub from_rev: String,
    pub to_rev: String,
    #[serde(default)]
    pub process_kind: ManufacturingProcessKind,
    pub currency: Currency,
    /// WIP book cost per machined unit written off when additive geometry forces scrap.
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_unit_cost: Decimal,
    /// Optional replacement raw casting/blank cost per scrapped unit.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub replacement_blank_unit_cost: Decimal,
}

/// SAP `AEOI` Engineering Change Management object link (`Material`, `BOM`, `Document`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AeoiObjectLink {
    pub aennr: String,
    /// SAP object category (`AEOI.AETYP`, e.g. `"41"` Material, `"02"` BOM, `"25"` DMS Document).
    pub object_type: String,
    pub object_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_component: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_component: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_rev: Option<String>,
}

/// Open SAP production order (`AFKO` + operation confirmation progress).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapOpenWorkOrder {
    /// Production order number (`AFKO.AUFNR`, e.g. `"0001004421"`).
    pub aufnr: String,
    pub part_id: PartId,
    pub plant: PlantId,
    /// Order revision level (`AFKO.REVLV`, e.g. `"02"`).
    pub revlv: String,
    /// Total order quantity (`AFKO.GAMNG`).
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    /// Basic start date (`AFKO.GSTRP`).
    pub gstrp: NaiveDate,
    /// Basic finish date (`AFKO.GLTRP`).
    pub gltrp: NaiveDate,
    /// Units already past the affected machining operation (irreversible if ECO adds material).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_past_affected_op: Decimal,
    /// Affected operation sequence (e.g. `Some(20)` for CNC Milling Op `0020`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected_op_seq: Option<u32>,
    /// Optional per-order WIP unit cost overriding `AenrChangeMaster.wip_unit_cost`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub wip_unit_cost_override: Option<Decimal>,
}

/// Open SAP production order component reservation (`RESB`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapOrderReservation {
    pub rsnum: String,
    pub rspos: String,
    pub aufnr: String,
    pub component_part_id: PartId,
    pub plant: PlantId,
    #[serde(with = "rust_decimal::serde::str")]
    pub required_qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub withdrawn_qty: Decimal,
    pub required_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_rev: Option<String>,
}

/// Per-production-order cutover impact combining 3D additive geometry rules with `AFKO`/`RESB`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AenrWorkOrderImpact {
    pub aufnr: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub revlv: String,
    pub gstrp: NaiveDate,
    pub gltrp: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    /// Machined WIP units that MUST be scrapped (`3 EA` on `AFKO 0001004421`).
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_wip_qty: Decimal,
    pub scrap_wip_cost: Money,
    /// Unstarted raw castings/blanks eligible for zero-cost cutover (`7 EA` on `AFKO 0001004421`).
    #[serde(with = "rust_decimal::serde::str")]
    pub zero_cost_cutover_qty: Decimal,
    /// Replacement raw castings required to cover scrapped WIP (`3 EA` on `AFKO 0001004421`).
    #[serde(with = "rust_decimal::serde::str")]
    pub replacement_casting_qty: Decimal,
    pub replacement_casting_cost: Money,
    /// Machined units reworkable in place (nonzero only for subtractive-only geometry changes).
    #[serde(with = "rust_decimal::serde::str")]
    pub rework_in_place_qty: Decimal,
    /// `true` when scheduled on/after `AENR.DATUV` while still on old `REVLV` or stale `RESB`.
    pub stale_order_rev_flag: bool,
    pub stale_reservations: Vec<SapOrderReservation>,
    pub error_codes: Vec<String>,
    pub rationale: String,
}

/// Complete SAP `AENR`/`AEOI` cutover blast-radius report connected to 3D CAD [`GeometryDelta`]
/// and live `AFKO`/`RESB` orders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AenrCutoverBlastRadiusReport {
    pub aennr: String,
    pub datuv: NaiveDate,
    pub primary_part_id: PartId,
    pub plant: PlantId,
    pub from_rev: String,
    pub to_rev: String,
    pub process_kind: ManufacturingProcessKind,
    pub added_mm3: Option<f64>,
    pub removed_mm3: Option<f64>,
    pub is_additive_geometry: bool,
    pub rework_physically_impossible: bool,
    pub object_links: Vec<AeoiObjectLink>,
    pub work_order_impacts: Vec<AenrWorkOrderImpact>,
    pub findings: Vec<PlmAuditFinding>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_scrap_wip_qty: Decimal,
    pub total_scrap_wip_cost: Money,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_zero_cost_cutover_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_replacement_casting_qty: Decimal,
    pub total_replacement_casting_cost: Money,
}

/// Connects an SAP Engineering Change Master (`AENR`/`AEOI`) and its 3D [`GeometryDelta`] to
/// live open production orders (`AFKO`) and component reservations (`RESB`):
/// - Detects additive 3D changes (`added_mm3 > tolerance`) on subtractive/CNC or additive-print
///   parts and splits partially machined orders into **Scrap WIP** + **Zero-Cost Cutover** +
///   **Replacement Castings**.
/// - Flags any production order scheduled on/after `AENR.DATUV` still holding old-revision
///   `REVLV` or replaced `RESB` component reservations with **`ECM-STALE-ORDER-REV`**.
pub fn analyze_aenr_cutover_blast_radius(
    aenr: &AenrChangeMaster,
    aeoi: &[AeoiObjectLink],
    geom_delta: &GeometryDelta,
    open_wos: &[SapOpenWorkOrder],
    resb: &[SapOrderReservation],
) -> ErpResult<AenrCutoverBlastRadiusReport> {
    let added_mm3 = geom_delta.added_mm3;
    let removed_mm3 = geom_delta.removed_mm3;
    let is_additive_geometry = added_mm3.is_some_and(|v| v > DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3);
    let rework_physically_impossible = is_additive_geometry
        && matches!(
            aenr.process_kind,
            ManufacturingProcessKind::SubtractiveCnc | ManufacturingProcessKind::AdditivePrint
        );

    let replaced_components: BTreeSet<PartId> = aeoi
        .iter()
        .filter_map(|link| link.old_component.clone())
        .collect();

    let mut resb_by_order: BTreeMap<&str, Vec<&SapOrderReservation>> = BTreeMap::new();
    for r in resb {
        resb_by_order.entry(r.aufnr.as_str()).or_default().push(r);
    }

    let mut work_order_impacts = Vec::new();
    let mut findings = Vec::new();
    let mut total_scrap_qty = Decimal::ZERO;
    let mut total_scrap_cost = Decimal::ZERO;
    let mut total_cutover_qty = Decimal::ZERO;
    let mut total_replacement_qty = Decimal::ZERO;
    let mut total_replacement_cost = Decimal::ZERO;

    for wo in open_wos {
        if wo.part_id != aenr.primary_part_id && wo.plant != aenr.plant {
            continue;
        }
        if wo.planned_qty < Decimal::ZERO || wo.qty_past_affected_op < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "work order '{}' quantities cannot be negative",
                wo.aufnr
            )));
        }

        let past_op = wo.qty_past_affected_op.min(wo.planned_qty).normalize();
        let unstarted = (wo.planned_qty - past_op).max(Decimal::ZERO).normalize();
        let wip_unit = wo.wip_unit_cost_override.unwrap_or(aenr.wip_unit_cost);
        let blank_unit = aenr.replacement_blank_unit_cost;

        let order_resb = resb_by_order
            .get(wo.aufnr.as_str())
            .cloned()
            .unwrap_or_default();
        let stale_reservations: Vec<SapOrderReservation> = order_resb
            .into_iter()
            .filter(|r| {
                let is_replaced_comp = replaced_components.contains(&r.component_part_id);
                let is_old_rev = r
                    .component_rev
                    .as_deref()
                    .is_some_and(|rv| rv.trim() == aenr.from_rev.trim());
                let open_res = r.required_qty > r.withdrawn_qty;
                open_res && (is_replaced_comp || is_old_rev)
            })
            .cloned()
            .collect();

        let scheduled_on_or_after_cutover = wo.gstrp >= aenr.datuv
            || stale_reservations
                .iter()
                .any(|r| r.required_date >= aenr.datuv);
        let holds_old_order_rev = !wo.revlv.trim().eq_ignore_ascii_case(aenr.to_rev.trim());
        let stale_order_rev_flag =
            scheduled_on_or_after_cutover && (holds_old_order_rev || !stale_reservations.is_empty());

        let (scrap_wip_qty, rework_in_place_qty, replacement_casting_qty, zero_cost_cutover_qty) =
            if holds_old_order_rev {
                if rework_physically_impossible {
                    (past_op, Decimal::ZERO, past_op, unstarted)
                } else {
                    (Decimal::ZERO, past_op, Decimal::ZERO, unstarted)
                }
            } else {
                (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
            };

        let scrap_wip_cost = Money::new(scrap_wip_qty * wip_unit, aenr.currency).rounded();
        let replacement_casting_cost =
            Money::new(replacement_casting_qty * blank_unit, aenr.currency).rounded();

        let mut error_codes = Vec::new();
        let mut rationale_parts = Vec::new();

        if scrap_wip_qty > Decimal::ZERO {
            rationale_parts.push(format!(
                "{SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON} (+{:.1} mm³): scrap {} EA machined WIP (past Op {:04}) and procure {} EA replacement castings; cut over {} EA unstarted blanks at zero cost to Rev {}",
                added_mm3.unwrap_or(0.0),
                scrap_wip_qty,
                wo.affected_op_seq.unwrap_or(0),
                replacement_casting_qty,
                zero_cost_cutover_qty,
                aenr.to_rev
            ));
        } else if rework_in_place_qty > Decimal::ZERO {
            rationale_parts.push(format!(
                "Subtractive-only geometry change: rework {} EA machined WIP in place and cut over {} EA unstarted blanks to Rev {}",
                rework_in_place_qty, zero_cost_cutover_qty, aenr.to_rev
            ));
        }

        if stale_order_rev_flag {
            error_codes.push(ECM_STALE_ORDER_REV_CODE.to_string());
            let stale_parts: Vec<String> = stale_reservations
                .iter()
                .map(|r| r.component_part_id.0.clone())
                .collect();
            let msg = format!(
                "AFKO {} (GSTRP {} >= AENR {} DATUV {}) still holds Rev '{}' and stale RESB reservations [{}]",
                wo.aufnr,
                wo.gstrp,
                aenr.aennr,
                aenr.datuv,
                wo.revlv,
                stale_parts.join(", ")
            );
            rationale_parts.push(msg.clone());
            findings.push(PlmAuditFinding {
                code: ECM_STALE_ORDER_REV_CODE.to_string(),
                severity: PlmFindingSeverity::Error,
                object_id: wo.aufnr.clone(),
                plant: Some(wo.plant.clone()),
                message: msg,
            });
        }

        total_scrap_qty += scrap_wip_qty;
        total_scrap_cost += scrap_wip_cost.amount;
        total_cutover_qty += zero_cost_cutover_qty;
        total_replacement_qty += replacement_casting_qty;
        total_replacement_cost += replacement_casting_cost.amount;

        work_order_impacts.push(AenrWorkOrderImpact {
            aufnr: wo.aufnr.clone(),
            part_id: wo.part_id.clone(),
            plant: wo.plant.clone(),
            revlv: wo.revlv.clone(),
            gstrp: wo.gstrp,
            gltrp: wo.gltrp,
            planned_qty: wo.planned_qty.normalize(),
            scrap_wip_qty,
            scrap_wip_cost,
            zero_cost_cutover_qty,
            replacement_casting_qty,
            replacement_casting_cost,
            rework_in_place_qty,
            stale_order_rev_flag,
            stale_reservations,
            error_codes,
            rationale: rationale_parts.join("; "),
        });
    }

    Ok(AenrCutoverBlastRadiusReport {
        aennr: aenr.aennr.clone(),
        datuv: aenr.datuv,
        primary_part_id: aenr.primary_part_id.clone(),
        plant: aenr.plant.clone(),
        from_rev: aenr.from_rev.clone(),
        to_rev: aenr.to_rev.clone(),
        process_kind: aenr.process_kind,
        added_mm3,
        removed_mm3,
        is_additive_geometry,
        rework_physically_impossible,
        object_links: aeoi.to_vec(),
        work_order_impacts,
        findings,
        total_scrap_wip_qty: total_scrap_qty.normalize(),
        total_scrap_wip_cost: Money::new(total_scrap_cost, aenr.currency).rounded(),
        total_zero_cost_cutover_qty: total_cutover_qty.normalize(),
        total_replacement_casting_qty: total_replacement_qty.normalize(),
        total_replacement_casting_cost: Money::new(total_replacement_cost, aenr.currency).rounded(),
    })
}

// ============================================================================
// 2. DMS Document Info Records (`DRAW` / `DRAD` / `DRAT`)
// ============================================================================

/// SAP DMS Document Info Record (`DRAW` + `DRAT`) linked to a business object via `DRAD`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmsDocumentLink {
    /// Document type (`DRAW.DOKAR`, e.g. `"STP"`, `"DRW"`, `"MTR"`).
    pub dokar: String,
    /// Document number (`DRAW.DOKNR`, e.g. `"CAD-BK-HSG-400"`, `"DRW-BK-HSG-400"`).
    pub doknr: String,
    /// Document version (`DRAW.DOKVR`, e.g. `"03"`, `"04"`).
    pub dokvr: String,
    /// Document part (`DRAW.DOKTL`, default `"000"`).
    #[serde(default = "default_doktl")]
    pub doktl: String,
    /// Document status (`DRAW.DOKST`: `"RL"` Released, `"IA"` In Work draft, `"OB"` Obsolete).
    pub dokst: String,
    /// Document description (`DRAT.DKTXT`).
    pub description: String,
    /// Linked SAP object table (`DRAD.DOKOB`, e.g. `"MARA"`, `"MCHA"`, `"EKKO"`).
    pub linked_object_type: String,
    /// Linked SAP object key (`DRAD.OBJKY`, e.g. `"BK-HSG-400"`, `"B2026-099"`).
    pub linked_object_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path_or_url: Option<String>,
}

fn default_doktl() -> String {
    "000".to_string()
}

impl DmsDocumentLink {
    /// Strictly returns `true` ONLY when `DRAW.DOKST == "RL"` (Released), blocking `IA`
    /// (In Work) drafts and obsolete versions from external supplier packets.
    pub fn is_supplier_releasable(&self) -> bool {
        self.dokst.trim().eq_ignore_ascii_case("RL")
    }

    pub fn is_in_work_draft(&self) -> bool {
        self.dokst.trim().eq_ignore_ascii_case("IA")
    }

    pub fn display_key(&self) -> String {
        format!("{} v{} [{}]", self.doknr, self.dokvr, self.dokst.trim())
    }
}

/// Excluded unreleased document entry explaining why a DMS record was withheld from suppliers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedDmsDocument {
    pub document: DmsDocumentLink,
    pub block_reason: String,
}

/// Supplier-safe DMS document packet segregating `RL` released files from blocked `IA` drafts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierDocumentPacket {
    pub object_key: String,
    pub included_released: Vec<DmsDocumentLink>,
    pub excluded_unreleased: Vec<ExcludedDmsDocument>,
}

/// Filters DMS links to ONLY `dokst == "RL"` supplier-releasable documents.
pub fn filter_supplier_releasable_docs(docs: &[DmsDocumentLink]) -> Vec<&DmsDocumentLink> {
    docs.iter().filter(|d| d.is_supplier_releasable()).collect()
}

/// Builds a supplier packet for `object_key`, strictly including only `DOKST='RL'` documents and
/// explicitly recording every withheld `IA`/unreleased draft.
pub fn build_supplier_document_packet(
    docs: &[DmsDocumentLink],
    object_key: &str,
) -> SupplierDocumentPacket {
    let mut included_released = Vec::new();
    let mut excluded_unreleased = Vec::new();

    for doc in docs.iter().filter(|d| d.linked_object_key == object_key) {
        if doc.is_supplier_releasable() {
            included_released.push(doc.clone());
        } else {
            let reason = if doc.is_in_work_draft() {
                format!(
                    "Blocked from supplier packet: DRAW.DOKST='IA' (In-Work draft) on {} v{}",
                    doc.doknr, doc.dokvr
                )
            } else {
                format!(
                    "Blocked from supplier packet: DRAW.DOKST='{}' (requires 'RL' Released) on {} v{}",
                    doc.dokst.trim(),
                    doc.doknr,
                    doc.dokvr
                )
            };
            excluded_unreleased.push(ExcludedDmsDocument {
                document: doc.clone(),
                block_reason: reason,
            });
        }
    }

    SupplierDocumentPacket {
        object_key: object_key.to_string(),
        included_released,
        excluded_unreleased,
    }
}

// ============================================================================
// 3. Classification Profile (`KLAH` / `KSSK` / `CABN` / `AUSP` + `ZZ_*`)
// ============================================================================

/// Single characteristic value from SAP Classification (`CABN`/`CAWN`/`AUSP`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassificationAttribute {
    /// Characteristic name (`CABN.ATNAM`, e.g. `"Z_ALLOY"`, `"Z_ATEX_CERT"`).
    pub atnam: String,
    /// Characteristic description (`CABNT.ATBEZ`).
    pub description: String,
    /// Value (`AUSP.ATWRT` or formatted numeric `ATFLV`).
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default)]
    pub is_custom_zz: bool,
}

impl ClassificationAttribute {
    pub fn new(
        atnam: impl Into<String>,
        description: impl Into<String>,
        value: impl Into<String>,
        unit: Option<String>,
    ) -> Self {
        let name = atnam.into();
        let is_custom_zz = name.to_ascii_uppercase().starts_with("ZZ_");
        Self {
            atnam: name,
            description: description.into(),
            value: value.into(),
            unit,
            is_custom_zz,
        }
    }
}

/// Structured SAP PLM Classification Profile (`KLAH`/`KSSK`/`CABN`/`AUSP`) plus preserved
/// `ZZ_*` append attributes for engineering inspection and search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassificationProfile {
    pub object_key: String,
    /// Class type (`KLAH.KLART`, e.g. `"001"` Material Class).
    pub class_type: String,
    /// Class name (`KLAH.CLASS`, e.g. `"Z_HYD_METALLURGY"`).
    pub class_name: String,
    pub attributes: Vec<ClassificationAttribute>,
    /// Preserved `MARA`/`MARC`/`MCH1` custom `ZZ_*` append fields (e.g. `ZZ_EXPORT_ECCN='2B201'`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub zz_extensions: BTreeMap<String, String>,
}

impl ClassificationProfile {
    /// Looks up an attribute value by `CABN.ATNAM` or `ZZ_*` extension key (case-insensitive).
    pub fn get(&self, key: &str) -> Option<&str> {
        if let Some(attr) = self
            .attributes
            .iter()
            .find(|a| a.atnam.eq_ignore_ascii_case(key))
        {
            return Some(attr.value.as_str());
        }
        self.zz_extensions
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Case-insensitive full-text search across object key, class name, `AUSP` attributes,
    /// and `ZZ_*` custom fields.
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        if self.object_key.to_ascii_lowercase().contains(&q)
            || self.class_name.to_ascii_lowercase().contains(&q)
        {
            return true;
        }
        if self.attributes.iter().any(|a| {
            a.atnam.to_ascii_lowercase().contains(&q)
                || a.description.to_ascii_lowercase().contains(&q)
                || a.value.to_ascii_lowercase().contains(&q)
        }) {
            return true;
        }
        self.zz_extensions.iter().any(|(k, v)| {
            k.to_ascii_lowercase().contains(&q) || v.to_ascii_lowercase().contains(&q)
        })
    }

    /// Exact case-insensitive multi-attribute filter across `AUSP` and `ZZ_*` fields.
    pub fn matches_filters(&self, filters: &BTreeMap<String, String>) -> bool {
        filters.iter().all(|(k, expected)| {
            self.get(k)
                .is_some_and(|actual| actual.trim().eq_ignore_ascii_case(expected.trim()))
        })
    }
}

/// Searches classification profiles by optional free-text query and exact attribute filters.
pub fn search_classification_profiles<'a>(
    profiles: &'a [ClassificationProfile],
    query: Option<&str>,
    attr_filters: &BTreeMap<String, String>,
) -> Vec<&'a ClassificationProfile> {
    profiles
        .iter()
        .filter(|p| query.is_none_or(|q| p.matches_query(q)) && p.matches_filters(attr_filters))
        .collect()
}

// ============================================================================
// 4. Plant Material Status (`MARA.MSTAE` / `MARC.MMSTA` / `T141`)
// ============================================================================

/// Operational action validated against SAP `T141` material status rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlantOrderAction {
    PurchaseOrder,
    WorkOrder,
    SalesOrder,
    MrpPlanning,
}

/// SAP `T141` / `T141T` Plant-Specific & Cross-Plant Material Status rule definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct T141StatusRule {
    /// Status code (`T141.MMSTA`, e.g. `"04"`, `"02"`, `"01"`).
    pub status_code: String,
    /// Human description (`T141T.MTSTB`).
    pub description: String,
    /// Blocks purchasing (`T141.DEINK == 'B'`).
    pub block_purchasing: bool,
    /// Blocks production / work orders (`T141.DFERT == 'B'`).
    pub block_production: bool,
    /// Blocks BOM explosion (`T141.DSTPL == 'B'`).
    #[serde(default)]
    pub block_bom: bool,
    /// Blocks MRP planning (`T141.DDISP == 'B'`).
    #[serde(default)]
    pub block_mrp: bool,
    /// Warning only on purchasing (`T141.DEINK == 'A'`).
    #[serde(default)]
    pub warn_purchasing: bool,
    /// Warning only on production (`T141.DFERT == 'A'`).
    #[serde(default)]
    pub warn_production: bool,
}

impl T141StatusRule {
    /// Standard Brenner-Kessler / SAP `T141` rule table (`01`, `02`, `04`).
    pub fn standard_sap_defaults() -> Vec<Self> {
        vec![
            Self {
                status_code: "01".into(),
                description: "Blocked for Procurement / Design In-Work".into(),
                block_purchasing: true,
                block_production: true,
                block_bom: false,
                block_mrp: true,
                warn_purchasing: false,
                warn_production: false,
            },
            Self {
                status_code: "02".into(),
                description: "Spares Only — No New Production".into(),
                block_purchasing: false,
                block_production: true,
                block_bom: false,
                block_mrp: false,
                warn_purchasing: true,
                warn_production: false,
            },
            Self {
                status_code: "04".into(),
                description: "Blocked for Procurement & Production".into(),
                block_purchasing: true,
                block_production: true,
                block_bom: true,
                block_mrp: true,
                warn_purchasing: false,
                warn_production: false,
            },
        ]
    }
}

/// Result returned when material status validation succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialStatusCheckResult {
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_mstae: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_mmsta: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn clean_status_code(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

/// Validates `MARA.MSTAE` (cross-plant) and `MARC.MMSTA` (plant-specific) against `T141` rules
/// for PO/WO creation. Fails closed (`Err`) whenever an active status blocks purchasing or
/// production (e.g. `MARC.MMSTA='04'` in Plant `2010`), while allowing unblocked plants (e.g.
/// Plant `1010` with empty `MMSTA`).
pub fn validate_plant_material_status(
    mstae: Option<&str>,
    mmsta: Option<&str>,
    t141: &[T141StatusRule],
) -> ErpResult<MaterialStatusCheckResult> {
    let mstae_code = clean_status_code(mstae);
    let mmsta_code = clean_status_code(mmsta);
    let mut warnings = Vec::new();

    for (source_field, code_opt) in [("MARA.MSTAE", mstae_code), ("MARC.MMSTA", mmsta_code)] {
        let Some(code) = code_opt else {
            continue;
        };
        let rule = t141
            .iter()
            .find(|r| r.status_code.trim().eq_ignore_ascii_case(code))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "Material status '{code}' in SAP field {source_field} is not one SAP's T141 table defines, so it blocks"
                ))
            })?;

        if rule.block_purchasing || rule.block_production {
            return Err(ErpError::Validation(format!(
                "Material status '{}' ({}) in SAP field {source_field} blocks purchasing and production",
                rule.status_code, rule.description
            )));
        }
        if rule.warn_purchasing || rule.warn_production {
            warnings.push(format!(
                "Material status '{}' ({}) in SAP field {source_field} calls for care",
                rule.status_code, rule.description
            ));
        }
    }

    Ok(MaterialStatusCheckResult {
        allowed: true,
        active_mstae: mstae_code.map(str::to_string),
        active_mmsta: mmsta_code.map(str::to_string),
        warnings,
    })
}

/// Action- and effective-date-aware variant of [`validate_plant_material_status`] supporting
/// fine-grained rules such as `MMSTA='02'` (*Spares Only — No New Production* blocking
/// `WorkOrder` while allowing spare-parts `PurchaseOrder` with a warning).
pub fn validate_plant_material_status_for_action(
    mstae: Option<&str>,
    mmsta: Option<&str>,
    t141: &[T141StatusRule],
    action: PlantOrderAction,
    effective_from: Option<NaiveDate>,
    as_of: Option<NaiveDate>,
) -> ErpResult<MaterialStatusCheckResult> {
    if let (Some(eff), Some(today)) = (effective_from, as_of) {
        if today < eff {
            return Ok(MaterialStatusCheckResult {
                allowed: true,
                active_mstae: None,
                active_mmsta: None,
                warnings: Vec::new(),
            });
        }
    }

    let mstae_code = clean_status_code(mstae);
    let mmsta_code = clean_status_code(mmsta);
    let mut warnings = Vec::new();

    for (source_field, code_opt) in [("MARA.MSTAE", mstae_code), ("MARC.MMSTA", mmsta_code)] {
        let Some(code) = code_opt else {
            continue;
        };
        let rule = t141
            .iter()
            .find(|r| r.status_code.trim().eq_ignore_ascii_case(code))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "Material status '{code}' in SAP field {source_field} is not one SAP's T141 table defines, so it blocks"
                ))
            })?;

        let blocked = match action {
            PlantOrderAction::PurchaseOrder => rule.block_purchasing,
            PlantOrderAction::WorkOrder => rule.block_production,
            PlantOrderAction::MrpPlanning => rule.block_mrp,
            PlantOrderAction::SalesOrder => rule.block_purchasing && rule.block_production,
        };
        if blocked {
            return Err(ErpError::Validation(format!(
                "Material status '{}' ({}) in SAP field {source_field} blocks {}",
                rule.status_code,
                rule.description,
                match action {
                    PlantOrderAction::PurchaseOrder => "purchase orders",
                    PlantOrderAction::WorkOrder => "work orders",
                    PlantOrderAction::SalesOrder => "sales orders",
                    PlantOrderAction::MrpPlanning => "planning",
                }
            )));
        }

        let warned = match action {
            PlantOrderAction::PurchaseOrder => rule.warn_purchasing,
            PlantOrderAction::WorkOrder => rule.warn_production,
            _ => false,
        };
        if warned {
            warnings.push(format!(
                "Material status '{}' ({}) in SAP field {source_field} calls for care",
                rule.status_code, rule.description
            ));
        }
    }

    Ok(MaterialStatusCheckResult {
        allowed: true,
        active_mstae: mstae_code.map(str::to_string),
        active_mmsta: mmsta_code.map(str::to_string),
        warnings,
    })
}

// ============================================================================
// 5. Cross-Plant `MARC.REVLV` Drift Detection
// ============================================================================

/// Plant-level revision & status snapshot (`MARC.REVLV`, `MARC.MMSTA`, `MARC.MMSTD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantRevisionSnapshot {
    pub part_id: PartId,
    pub plant: PlantId,
    pub revlv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmsta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmstd: Option<NaiveDate>,
}

/// Cross-plant revision drift anomaly (`PLM-CROSS-PLANT-REVLV-DRIFT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossPlantRevlvDriftFinding {
    /// Always [`PLM_CROSS_PLANT_REVLV_DRIFT_CODE`] (`"PLM-CROSS-PLANT-REVLV-DRIFT"`).
    pub code: String,
    pub severity: PlmFindingSeverity,
    pub part_id: PartId,
    pub highest_plant: PlantId,
    pub highest_revlv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_mmsta: Option<String>,
    pub lagging_plant: PlantId,
    pub lagging_revlv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lagging_mmsta: Option<String>,
    /// `true` when the highest-revision plant is status-blocked (e.g. `MMSTA='04'`) while the
    /// lagging plant remains unblocked and still buying/building an obsolete revision!
    pub is_unblocked_lagging_on_blocked_latest: bool,
    pub message: String,
}

/// Detects cross-plant `MARC.REVLV` drift across all materials, emitting
/// **`PLM-CROSS-PLANT-REVLV-DRIFT`** whenever one plant lags behind another plant's revision
/// level (e.g. Plant `2010` at `Rev 03` vs Plant `1010` at `Rev 01`).
pub fn detect_cross_plant_revlv_drift(
    plant_revs: &[PlantRevisionSnapshot],
) -> Vec<CrossPlantRevlvDriftFinding> {
    let mut by_part: BTreeMap<&PartId, Vec<&PlantRevisionSnapshot>> = BTreeMap::new();
    for snap in plant_revs {
        by_part.entry(&snap.part_id).or_default().push(snap);
    }

    let mut findings = Vec::new();

    for (part_id, mut snaps) in by_part {
        if snaps.len() < 2 {
            continue;
        }
        snaps.sort_by(|a, b| a.plant.cmp(&b.plant));

        let highest = snaps
            .iter()
            .copied()
            .max_by(|a, b| {
                compare_serial(a.revlv.trim(), b.revlv.trim())
                    .then_with(|| b.plant.cmp(&a.plant))
            })
            .expect("snaps has >= 2 elements");

        let highest_blocked = clean_status_code(highest.mmsta.as_deref()).is_some();

        for snap in snaps {
            if compare_serial(snap.revlv.trim(), highest.revlv.trim()).is_lt() {
                let lagging_unblocked = clean_status_code(snap.mmsta.as_deref()).is_none();
                let critical_unblocked_lag = highest_blocked && lagging_unblocked;

                let msg = format!(
                    "{}: material '{}' has Plant {} at REVLV '{}' (MMSTA='{}') while Plant {} lags at REVLV '{}' (MMSTA='{}')",
                    PLM_CROSS_PLANT_REVLV_DRIFT_CODE,
                    part_id,
                    highest.plant,
                    highest.revlv,
                    highest.mmsta.as_deref().unwrap_or(""),
                    snap.plant,
                    snap.revlv,
                    snap.mmsta.as_deref().unwrap_or("")
                );

                findings.push(CrossPlantRevlvDriftFinding {
                    code: PLM_CROSS_PLANT_REVLV_DRIFT_CODE.to_string(),
                    severity: PlmFindingSeverity::Error,
                    part_id: part_id.clone(),
                    highest_plant: highest.plant.clone(),
                    highest_revlv: highest.revlv.clone(),
                    highest_mmsta: highest.mmsta.clone(),
                    lagging_plant: snap.plant.clone(),
                    lagging_revlv: snap.revlv.clone(),
                    lagging_mmsta: snap.mmsta.clone(),
                    is_unblocked_lagging_on_blocked_latest: critical_unblocked_lag,
                    message: msg,
                });
            }
        }
    }

    findings
}

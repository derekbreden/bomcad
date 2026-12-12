//! Provisional / Progressive BOM management for Engineer-to-Order (ETO) projects.
//!
//! Enables purchasing to release long-lead items (copper windings, drive motors, slip rings)
//! into project-dedicated Q-Stock (`1330`) months before final mechanical brackets freeze in CAD.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, Currency, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    FxTable, InMemoryEventStore, LotId, Money, PartId, Permission, Qty, Revision, SerialNo,
    StorageLocation, Unit, VendorId, WbsId,
};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, PostMovementResult, StockBucket};
use bomcad_procure::{
    GoodsReceipt, GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PurchaseOrder,
    SourcingCatalog,
};

use crate::project::EtoProject;

/// Engineering maturity of a [`ProgressiveBomLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BomLineMaturity {
    /// Preliminary engineering line still under CAD iteration (e.g. brackets, weldments).
    /// Held back from procurement until engineering freezes the design.
    DraftEngineering,
    /// Long-lead item approved for early procurement into project-dedicated Q-Stock (`1330`)
    /// before full mechanical CAD freeze.
    ProvisionalLongLead,
    /// Final engineering-released line pinned to an immutable Git commit SHA.
    EngineeredFrozen,
    /// Replaced by a newer engineering line; preserved for full auditability.
    Superseded,
}

impl BomLineMaturity {
    pub fn is_releasable_provisionally(self) -> bool {
        matches!(self, Self::ProvisionalLongLead)
    }

    pub fn is_frozen(self) -> bool {
        matches!(self, Self::EngineeredFrozen)
    }
}

/// Single material requirement line in an ETO [`ProgressiveBom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressiveBomLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    pub wbs_id: WbsId,
    pub qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_estimated_cost: Decimal,
    pub lead_days: u32,
    pub maturity: BomLineMaturity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    pub storage_location: StorageLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_po_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_po_line_no: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub released_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_q_stock_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by_line: Option<u32>,
}

impl ProgressiveBomLine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        line_no: u32,
        part_id: impl Into<PartId>,
        description: impl Into<String>,
        wbs_id: impl Into<WbsId>,
        qty: Qty,
        unit_estimated_cost: Decimal,
        lead_days: u32,
        maturity: BomLineMaturity,
    ) -> Self {
        Self {
            line_no,
            part_id: part_id.into(),
            description: description.into(),
            wbs_id: wbs_id.into(),
            qty,
            unit_estimated_cost,
            lead_days,
            maturity,
            vendor_id: None,
            storage_location: StorageLocation::from("Q-PROJ"),
            released_po_id: None,
            released_po_line_no: None,
            released_qty: Decimal::ZERO,
            received_q_stock_qty: Decimal::ZERO,
            frozen_git_commit: None,
            superseded_by_line: None,
        }
    }

    pub fn with_vendor(mut self, vendor_id: impl Into<VendorId>) -> Self {
        self.vendor_id = Some(vendor_id.into());
        self
    }

    pub fn with_storage_location(mut self, loc: impl Into<StorageLocation>) -> Self {
        self.storage_location = loc.into();
        self
    }

    pub fn estimated_extended_cost(&self, currency: Currency) -> Money {
        Money::new(self.qty.value * self.unit_estimated_cost, currency).rounded()
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.line_no == 0 {
            return Err(ErpError::Validation("BOM line_no must be >= 1".into()));
        }
        if self.qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "BOM line {} ({}) qty must be positive",
                self.line_no, self.part_id
            )));
        }
        if self.unit_estimated_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "BOM line {} ({}) unit_estimated_cost cannot be negative",
                self.line_no, self.part_id
            )));
        }
        Ok(())
    }
}

/// Progressive Bill of Materials attached to an [`EtoProject`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressiveBom {
    pub project_id: String,
    pub revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub lines: Vec<ProgressiveBomLine>,
}

impl ProgressiveBom {
    pub fn new(project_id: impl Into<String>, revision: impl Into<Revision>) -> Self {
        Self {
            project_id: project_id.into(),
            revision: revision.into(),
            git_commit: None,
            lines: Vec::new(),
        }
    }

    pub fn add_line(&mut self, line: ProgressiveBomLine) -> ErpResult<()> {
        line.validate()?;
        if self.lines.iter().any(|l| l.line_no == line.line_no) {
            return Err(ErpError::Validation(format!(
                "duplicate progressive BOM line_no {}",
                line.line_no
            )));
        }
        self.lines.push(line);
        Ok(())
    }

    pub fn line(&self, line_no: u32) -> Option<&ProgressiveBomLine> {
        self.lines.iter().find(|l| l.line_no == line_no)
    }

    pub fn line_mut(&mut self, line_no: u32) -> Option<&mut ProgressiveBomLine> {
        self.lines.iter_mut().find(|l| l.line_no == line_no)
    }

    pub fn lines_by_maturity(&self, maturity: BomLineMaturity) -> Vec<&ProgressiveBomLine> {
        self.lines
            .iter()
            .filter(|l| l.maturity == maturity)
            .collect()
    }

    pub fn is_fully_frozen(&self) -> bool {
        !self.lines.is_empty()
            && self
                .lines
                .iter()
                .all(|l| matches!(l.maturity, BomLineMaturity::EngineeredFrozen | BomLineMaturity::Superseded))
    }

    pub fn total_estimated_cost(&self, currency: Currency) -> Money {
        let sum = self
            .lines
            .iter()
            .filter(|l| l.maturity != BomLineMaturity::Superseded)
            .fold(Decimal::ZERO, |acc, l| acc + l.estimated_extended_cost(currency).amount);
        Money::new(sum, currency).rounded()
    }
}

/// WBS-tagged purchase requisition generated during provisional or frozen BOM release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionalRequisition {
    pub requisition_id: String,
    pub project_id: String,
    pub bom_line_no: u32,
    pub wbs_id: WbsId,
    pub part_id: PartId,
    pub description: String,
    pub vendor_id: VendorId,
    #[serde(with = "rust_decimal::serde::str")]
    pub order_qty: Decimal,
    pub unit: Unit,
    pub unit_price: Money,
    pub extended_cost: Money,
    pub lead_days: u32,
    pub expected_delivery: NaiveDate,
    pub target_bucket: StockBucket,
    pub storage_location: StorageLocation,
    pub po_id: String,
    pub po_line_no: u32,
}

/// Result of releasing provisional long-lead lines into WBS-tagged POs and Q-stock commitments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvisionalReleaseResult {
    pub requisitions: Vec<ProvisionalRequisition>,
    pub purchase_orders: Vec<PurchaseOrder>,
    /// Line numbers intentionally held back because their engineering CAD is still in `DraftEngineering`.
    pub held_engineering_lines: Vec<u32>,
    pub committed_total: Money,
    pub wbs_event: EventEnvelope,
}

/// Optional replacement line applied during [`freeze_progressive_bom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomLineSupersession {
    pub old_line_no: u32,
    pub replacement_line: ProgressiveBomLine,
}

/// Summary returned by [`freeze_progressive_bom`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BomFreezeResult {
    pub project_id: String,
    pub revision: Revision,
    pub git_commit: String,
    pub frozen_line_nos: Vec<u32>,
    pub superseded_line_nos: Vec<u32>,
    pub wbs_event: EventEnvelope,
}

/// Input to receive goods from an ETO PO directly into project-dedicated Q-Stock (`1330`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QStockReceiptInput {
    pub gr_id: String,
    pub po_line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub receipt_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<StorageLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
}

/// Atomic result of receiving ETO procurement goods into Q-Stock (`1330`).
#[derive(Debug, Clone)]
pub struct QStockReceiptOutcome {
    pub goods_receipt: GoodsReceipt,
    pub stock_movement: PostMovementResult,
    pub wbs_id: WbsId,
    pub q_stock_value: Money,
    pub wbs_event: EventEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProvisionalBomReleasedPayload {
    pub project_id: String,
    pub released_lines: Vec<ReleasedLineSnapshot>,
    pub held_engineering_lines: Vec<u32>,
    pub committed_by_wbs: BTreeMap<WbsId, Decimal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ReleasedLineSnapshot {
    pub line_no: u32,
    pub wbs_id: WbsId,
    pub vendor_id: VendorId,
    pub po_id: String,
    pub po_line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub released_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub committed_cost: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BomFrozenPayload {
    pub project_id: String,
    pub revision: Revision,
    pub git_commit: String,
    pub frozen_line_nos: Vec<u32>,
    pub superseded_line_nos: Vec<u32>,
    pub added_lines: Vec<ProgressiveBomLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct QStockReceivedPayload {
    pub project_id: String,
    pub wbs_id: WbsId,
    pub po_id: String,
    pub gr_id: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_line_no: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cost_delta: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub commitment_relieved: Decimal,
}

/// Releases all un-released `ProvisionalLongLead` lines on `project.progressive_bom` into
/// WBS-tagged purchase requisitions and drafted [`PurchaseOrder`]s (grouped by vendor),
/// while explicitly holding back `DraftEngineering` lines (such as un-frozen brackets).
#[allow(clippy::too_many_arguments)]
pub fn release_provisional_procurement(
    project: &mut EtoProject,
    sourcing: Option<&SourcingCatalog>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
    po_prefix: &str,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<ProvisionalReleaseResult> {
    release_bom_lines_by_maturity(
        project,
        BomLineMaturity::ProvisionalLongLead,
        sourcing,
        fx_table,
        as_of,
        po_prefix,
        actor,
        store,
        writer_id,
    )
}

/// Releases all un-released `EngineeredFrozen` lines on `project.progressive_bom` after CAD freeze.
#[allow(clippy::too_many_arguments)]
pub fn release_frozen_procurement(
    project: &mut EtoProject,
    sourcing: Option<&SourcingCatalog>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
    po_prefix: &str,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<ProvisionalReleaseResult> {
    release_bom_lines_by_maturity(
        project,
        BomLineMaturity::EngineeredFrozen,
        sourcing,
        fx_table,
        as_of,
        po_prefix,
        actor,
        store,
        writer_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn release_bom_lines_by_maturity(
    project: &mut EtoProject,
    target_maturity: BomLineMaturity,
    sourcing: Option<&SourcingCatalog>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
    po_prefix: &str,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<ProvisionalReleaseResult> {
    Authorizer::check(
        actor,
        Permission::WriteDraft,
        &project.company,
        Some(&project.plant),
    )?;
    if po_prefix.trim().is_empty() {
        return Err(ErpError::Validation("po_prefix cannot be empty".into()));
    }

    let mut held_engineering_lines = Vec::new();
    struct ResolvedLine {
        bom_line_no: u32,
        wbs_id: WbsId,
        part_id: PartId,
        description: String,
        vendor_id: VendorId,
        order_qty: Decimal,
        unit: Unit,
        unit_price_project_ccy: Decimal,
        extended_project_ccy: Money,
        lead_days: u32,
        expected_delivery: NaiveDate,
        storage_location: StorageLocation,
    }

    let mut by_vendor: BTreeMap<VendorId, Vec<ResolvedLine>> = BTreeMap::new();

    for line in &project.progressive_bom.lines {
        if line.maturity == BomLineMaturity::DraftEngineering {
            held_engineering_lines.push(line.line_no);
            continue;
        }
        if line.maturity != target_maturity || line.released_po_id.is_some() {
            continue;
        }
        if !project.elements.contains_key(&line.wbs_id) {
            return Err(ErpError::NotFound(format!(
                "BOM line {} references unknown WBS element '{}'",
                line.line_no, line.wbs_id
            )));
        }

        let (vendor_id, order_qty, unit_price, lead_days) = if let Some(cat) = sourcing {
            if let Ok(opt) = cat.best_source_for(
                &line.part_id,
                line.qty.value,
                Some(project.currency),
                fx_table,
                as_of,
            ) {
                let unit_in_proj_ccy = if opt.unit_price.currency == project.currency {
                    opt.unit_price.amount
                } else {
                    (opt.comparison_cost.amount / opt.order_qty).round_dp_with_strategy(
                        project.currency.minor_units().max(4),
                        RoundingStrategy::MidpointNearestEven,
                    )
                };
                (opt.vendor_id, opt.order_qty, unit_in_proj_ccy, opt.lead_days)
            } else {
                let vid = line.vendor_id.clone().ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "no sourcing record or default vendor_id configured for part '{}' (line {})",
                        line.part_id, line.line_no
                    ))
                })?;
                (vid, line.qty.value, line.unit_estimated_cost, line.lead_days)
            }
        } else {
            let vid = line.vendor_id.clone().ok_or_else(|| {
                ErpError::Validation(format!(
                    "BOM line {} ({}) requires vendor_id when no SourcingCatalog is provided",
                    line.line_no, line.part_id
                ))
            })?;
            (vid, line.qty.value, line.unit_estimated_cost, line.lead_days)
        };

        let raw_extended = order_qty.checked_mul(unit_price).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM line {} ({}) extended cost numeric overflow",
                line.line_no, line.part_id
            ))
        })?;
        let extended = Money::new(raw_extended, project.currency).rounded();
        let lead_delta = chrono::TimeDelta::try_days(i64::from(lead_days)).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM line {} ({}) lead_days ({lead_days}) out of valid date range",
                line.line_no, line.part_id
            ))
        })?;
        let expected_delivery = as_of.checked_add_signed(lead_delta).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM line {} ({}) expected_delivery date overflow for lead_days={lead_days}",
                line.line_no, line.part_id
            ))
        })?;

        by_vendor
            .entry(vendor_id.clone())
            .or_default()
            .push(ResolvedLine {
                bom_line_no: line.line_no,
                wbs_id: line.wbs_id.clone(),
                part_id: line.part_id.clone(),
                description: line.description.clone(),
                vendor_id,
                order_qty,
                unit: line.qty.unit,
                unit_price_project_ccy: unit_price,
                extended_project_ccy: extended,
                lead_days,
                expected_delivery,
                storage_location: line.storage_location.clone(),
            });
    }

    if by_vendor.is_empty() {
        return Err(ErpError::Validation(format!(
            "no un-released {:?} lines available to release on project '{}'",
            target_maturity, project.id
        )));
    }

    let mut requisitions = Vec::new();
    let mut purchase_orders = Vec::new();
    let mut released_snapshots = Vec::new();
    let mut committed_by_wbs: BTreeMap<WbsId, Decimal> = BTreeMap::new();
    let mut committed_total = Money::zero(project.currency);

    for (idx, (vendor_id, group)) in by_vendor.into_iter().enumerate() {
        let po_id = format!("{po_prefix}-{:03}", idx + 1);
        let mut po_lines = Vec::with_capacity(group.len());

        for (lidx, item) in group.into_iter().enumerate() {
            let po_line_no = (lidx as u32) + 1;
            po_lines.push(PoLine {
                line_no: po_line_no,
                part_id: item.part_id.clone(),
                description: item.description.clone(),
                ordered_qty: item.order_qty,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: item.unit,
                unit_price: item.unit_price_project_ccy,
                weight_kg_per_unit: None,
                wbs_id: Some(item.wbs_id.clone()),
                expected_delivery: Some(item.expected_delivery),
            });

            committed_total = committed_total.checked_add(item.extended_project_ccy)?;
            *committed_by_wbs
                .entry(item.wbs_id.clone())
                .or_insert(Decimal::ZERO) += item.extended_project_ccy.amount;

            requisitions.push(ProvisionalRequisition {
                requisition_id: format!("REQ-{}-L{:02}", project.id, item.bom_line_no),
                project_id: project.id.clone(),
                bom_line_no: item.bom_line_no,
                wbs_id: item.wbs_id.clone(),
                part_id: item.part_id.clone(),
                description: item.description,
                vendor_id: item.vendor_id.clone(),
                order_qty: item.order_qty,
                unit: item.unit,
                unit_price: Money::new(item.unit_price_project_ccy, project.currency),
                extended_cost: item.extended_project_ccy,
                lead_days: item.lead_days,
                expected_delivery: item.expected_delivery,
                target_bucket: StockBucket::ProjectQStock(item.wbs_id.clone()),
                storage_location: item.storage_location,
                po_id: po_id.clone(),
                po_line_no,
            });

            released_snapshots.push(ReleasedLineSnapshot {
                line_no: item.bom_line_no,
                wbs_id: item.wbs_id,
                vendor_id: item.vendor_id,
                po_id: po_id.clone(),
                po_line_no,
                released_qty: item.order_qty,
                committed_cost: item.extended_project_ccy.amount,
            });
        }

        let po = PurchaseOrder::draft(
            &po_id,
            project.company.clone(),
            project.plant.clone(),
            vendor_id,
            project.currency,
            project.functional_currency,
            project.fx_rate_to_functional,
            None,
            po_lines,
            actor,
            store,
            writer_id,
        )?;
        purchase_orders.push(po);
    }

    let payload = ProvisionalBomReleasedPayload {
        project_id: project.id.clone(),
        released_lines: released_snapshots.clone(),
        held_engineering_lines: held_engineering_lines.clone(),
        committed_by_wbs: committed_by_wbs.clone(),
    };
    let mut env = EventEnvelope::new(
        project.company.clone(),
        Some(project.plant.clone()),
        &actor.id,
        writer_id,
        "wbs",
        project.root_wbs.as_str(),
        "wbs.provisional_bom_released",
        serde_json::to_value(&payload)?,
    );
    if let Some(sha) = &project.git_commit {
        env = env.with_git_commit(sha.clone());
    }
    let appended = store.append(&[env])?;
    let wbs_event = appended
        .into_iter()
        .next()
        .ok_or_else(|| ErpError::Storage("wbs.provisional_bom_released not appended".into()))?;

    // Mutate project state only after all PO drafts and WBS events persisted cleanly.
    for snap in &released_snapshots {
        if let Some(line) = project.progressive_bom.line_mut(snap.line_no) {
            line.vendor_id = Some(snap.vendor_id.clone());
            line.released_po_id = Some(snap.po_id.clone());
            line.released_po_line_no = Some(snap.po_line_no);
            line.released_qty = snap.released_qty;
        }
    }
    for (wbs_id, added_commit) in &committed_by_wbs {
        if let Some(el) = project.elements.get_mut(wbs_id) {
            el.committed_po_cost += *added_commit;
        }
    }

    Ok(ProvisionalReleaseResult {
        requisitions,
        purchase_orders,
        held_engineering_lines,
        committed_total: committed_total.rounded(),
        wbs_event,
    })
}

/// Receives an approved ETO Purchase Order line into project-dedicated `Q-Stock` (`1330`),
/// updating the PO, posting an atomic MATDOC + ACDOCA `GoodsReceiptPo` (`DR 1330 / CR 2110`)
/// through [`LedgerService`], and rolling commitment into WBS actual cost.
#[allow(clippy::too_many_arguments)]
pub fn receive_q_stock_from_po(
    project: &mut EtoProject,
    po: &mut PurchaseOrder,
    input: QStockReceiptInput,
    policy: &LedgerPolicy,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<QStockReceiptOutcome> {
    Authorizer::check(
        actor,
        Permission::PostStock,
        &project.company,
        Some(&project.plant),
    )?;
    if po.company != project.company || po.plant != project.plant {
        return Err(ErpError::Validation(format!(
            "PO '{}' ({}/{}) does not match project '{}' ({}/{})",
            po.id, po.company, po.plant, project.id, project.company, project.plant
        )));
    }

    let po_line = po
        .lines
        .iter()
        .find(|l| l.line_no == input.po_line_no)
        .ok_or_else(|| {
            ErpError::NotFound(format!("PO '{}' line {} not found", po.id, input.po_line_no))
        })?
        .clone();

    let wbs_id = po_line.wbs_id.clone().ok_or_else(|| {
        ErpError::Validation(format!(
            "PO '{}' line {} has no wbs_id and cannot receive into project Q-Stock (1330)",
            po.id, po_line.line_no
        ))
    })?;
    if !project.elements.contains_key(&wbs_id) {
        return Err(ErpError::NotFound(format!(
            "WBS '{}' on PO '{}' line {} does not belong to project '{}'",
            wbs_id, po.id, po_line.line_no, project.id
        )));
    }

    // Validate/convert PO currency to project currency BEFORE mutating PO or posting stock/GL
    // so foreign PO amounts are never mixed raw into WBS actual_cost / committed_po_cost.
    let po_receipt_raw = input.quantity * po_line.unit_price;
    let receipt_cost_proj_ccy = if po.currency == project.currency {
        Money::new(po_receipt_raw, project.currency).rounded()
    } else if let Ok(rate) = policy
        .fx_table
        .rate(po.currency, project.currency, input.receipt_date)
    {
        Money::new(po_receipt_raw * rate, project.currency).rounded()
    } else if po.functional_currency == project.currency {
        Money::new(po_receipt_raw * po.fx_rate_to_functional, project.currency).rounded()
    } else {
        return Err(ErpError::CurrencyMismatch {
            expected: project.currency,
            actual: po.currency,
        });
    };

    let storage_loc = input
        .storage_location
        .clone()
        .unwrap_or_else(|| StorageLocation::from("Q-PROJ"));

    // Execute PO receipt + LedgerService movement against an isolated sandbox snapshot first,
    // then append `po.received`, `stock.received`, `journal.posted`, and `wbs.q_stock_received`
    // in one single atomic `store.append(&batch)` call so any ClosedPeriod / stock / serial
    // rejection never leaves PO permanently marked Received with zero stock/GL!
    let sandbox = InMemoryEventStore::new();
    let company_events = store.query(&EventFilter {
        company: Some(project.company.clone()),
        ..Default::default()
    })?;
    sandbox.append(&company_events)?;
    if po.company != project.company {
        let po_events = store.query(&EventFilter {
            company: Some(po.company.clone()),
            ..Default::default()
        })?;
        sandbox.append(&po_events)?;
    }
    let before_seq = sandbox.latest_seq()?;

    // 1. Update staged PO receipt state & emit `po.received` in sandbox (note: PurchaseOrder::receive_goods
    // returns a JournalEntry without appending `journal.posted`, so LedgerService owns the
    // canonical MATDOC + ACDOCA `DR 1330 / CR 2110` posting with zero duplicate GL entries).
    let mut staged_po = po.clone();
    let (goods_receipt, _po_je) = staged_po.receive_goods(
        GoodsReceiptRequest {
            gr_id: input.gr_id.clone(),
            receipt_date: input.receipt_date,
            delivery_note: input.delivery_note.clone(),
            fx_rate_to_functional: Some(po.fx_rate_to_functional),
            lines: vec![GoodsReceiptLineInput {
                po_line_no: input.po_line_no,
                quantity_received: input.quantity,
                lot_id: input.lot_id.clone(),
                storage_location: Some(storage_loc.as_str().to_string()),
            }],
        },
        actor,
        &sandbox,
        writer_id,
    )?;

    // 2. Post MATDOC 101 + ACDOCA (`DR 1330 Inventory Q-Stock / CR 2110 GR/IR`) tagged with `wbs_id` in sandbox.
    let mut mov = MovementRequest::goods_receipt_po(
        project.company.clone(),
        project.plant.clone(),
        storage_loc,
        po_line.part_id.clone(),
        Qty::new(input.quantity, po_line.unit),
        po_line.unit_price,
        input.receipt_date,
        format!("{}:{}", po.id, input.gr_id),
    )
    .with_bucket(StockBucket::ProjectQStock(wbs_id.clone()))
    .with_wbs(wbs_id.clone())
    .with_currency(po.currency)
    .with_fx_rate(po.fx_rate_to_functional);

    if let Some(lot) = input.lot_id.clone() {
        mov = mov.with_lot(lot);
    }
    if let Some(sn) = input.serial_no.clone() {
        mov = mov.with_serial(sn);
    }
    if let Some(sha) = &project.git_commit {
        mov = mov.with_git_commit(sha.clone());
    }

    let stock_movement = LedgerService::post_movement(&sandbox, actor, policy, mov)?;

    // 3. Convert PO commitment into incurred WBS actual cost & update BOM receipt progress.
    let bom_line_no = project
        .progressive_bom
        .lines
        .iter()
        .find(|l| {
            l.released_po_id.as_deref() == Some(po.id.as_str())
                && l.released_po_line_no == Some(input.po_line_no)
        })
        .map(|l| l.line_no);

    let commitment_relieved = project
        .elements
        .get(&wbs_id)
        .map(|el| el.committed_po_cost.min(receipt_cost_proj_ccy.amount))
        .unwrap_or(Decimal::ZERO);

    let wbs_payload = QStockReceivedPayload {
        project_id: project.id.clone(),
        wbs_id: wbs_id.clone(),
        po_id: po.id.clone(),
        gr_id: input.gr_id,
        part_id: po_line.part_id,
        bom_line_no,
        received_qty: input.quantity,
        actual_cost_delta: receipt_cost_proj_ccy.amount,
        commitment_relieved,
    };
    let wbs_env = EventEnvelope::new(
        project.company.clone(),
        Some(project.plant.clone()),
        &actor.id,
        writer_id,
        "wbs",
        project.root_wbs.as_str(),
        "wbs.q_stock_received",
        serde_json::to_value(&wbs_payload)?,
    );
    let wbs_env_id = wbs_env.id;

    let mut batch = sandbox.query(&EventFilter {
        since_seq: Some(before_seq),
        ..Default::default()
    })?;
    for ev in &mut batch {
        ev.seq = None;
    }
    batch.push(wbs_env);
    let appended = store.append(&batch)?;
    let wbs_event = appended
        .into_iter()
        .find(|e| e.id == wbs_env_id)
        .ok_or_else(|| ErpError::Storage("wbs.q_stock_received not appended".into()))?;

    *po = staged_po;

    if let Some(line_no) = bom_line_no
        && let Some(line) = project.progressive_bom.line_mut(line_no)
    {
        line.received_q_stock_qty += input.quantity;
    }
    if let Some(el) = project.elements.get_mut(&wbs_id) {
        el.committed_po_cost = (el.committed_po_cost - commitment_relieved).max(Decimal::ZERO);
        el.actual_cost += receipt_cost_proj_ccy.amount;
    }

    Ok(QStockReceiptOutcome {
        goods_receipt,
        q_stock_value: stock_movement.total_value,
        stock_movement,
        wbs_id,
        wbs_event,
    })
}

/// Freezes the progressive BOM to an immutable engineering `git_commit` SHA.
///
/// - Optionally supersedes provisional lines with final engineered replacements (`supersessions`).
/// - Transitions all specified lines (or all non-superseded lines when `line_nos` is `None`)
///   to [`BomLineMaturity::EngineeredFrozen`] and pins `git_commit` on both the BOM and each line.
/// - Persists `wbs.bom_frozen` to `EventStore` with `EventEnvelope.git_commit` populated.
#[allow(clippy::too_many_arguments)]
pub fn freeze_progressive_bom(
    project: &mut EtoProject,
    new_revision: impl Into<Revision>,
    git_commit: impl Into<String>,
    line_nos: Option<&[u32]>,
    supersessions: &[BomLineSupersession],
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<BomFreezeResult> {
    Authorizer::check(
        actor,
        Permission::ApproveEco,
        &project.company,
        Some(&project.plant),
    )?;
    let git_commit = git_commit.into();
    if git_commit.trim().is_empty() {
        return Err(ErpError::Validation(
            "freeze_progressive_bom requires a non-empty git_commit SHA".into(),
        ));
    }
    let new_revision = new_revision.into();

    // Validate supersessions up front before mutating state.
    let mut superseded_line_nos = Vec::new();
    let mut added_lines = Vec::new();
    for sup in supersessions {
        let Some(old) = project.progressive_bom.line(sup.old_line_no) else {
            return Err(ErpError::NotFound(format!(
                "cannot supersede unknown BOM line {}",
                sup.old_line_no
            )));
        };
        if old.maturity == BomLineMaturity::Superseded {
            return Err(ErpError::Validation(format!(
                "BOM line {} is already superseded",
                sup.old_line_no
            )));
        }
        sup.replacement_line.validate()?;
        if !project.elements.contains_key(&sup.replacement_line.wbs_id) {
            return Err(ErpError::NotFound(format!(
                "replacement BOM line {} references unknown WBS '{}'",
                sup.replacement_line.line_no, sup.replacement_line.wbs_id
            )));
        }
        if project
            .progressive_bom
            .line(sup.replacement_line.line_no)
            .is_some()
            || added_lines
                .iter()
                .any(|l: &ProgressiveBomLine| l.line_no == sup.replacement_line.line_no)
        {
            return Err(ErpError::Validation(format!(
                "replacement BOM line_no {} already exists",
                sup.replacement_line.line_no
            )));
        }
        superseded_line_nos.push(sup.old_line_no);
        let mut rep = sup.replacement_line.clone();
        rep.maturity = BomLineMaturity::EngineeredFrozen;
        rep.frozen_git_commit = Some(git_commit.clone());
        added_lines.push(rep);
    }

    // Determine which existing lines transition to EngineeredFrozen.
    let mut frozen_line_nos = Vec::new();
    for line in &project.progressive_bom.lines {
        if superseded_line_nos.contains(&line.line_no)
            || line.maturity == BomLineMaturity::Superseded
        {
            continue;
        }
        let selected = match line_nos {
            Some(list) => list.contains(&line.line_no),
            None => true,
        };
        if selected {
            frozen_line_nos.push(line.line_no);
        }
    }
    for rep in &added_lines {
        frozen_line_nos.push(rep.line_no);
    }
    if frozen_line_nos.is_empty() {
        return Err(ErpError::Validation(
            "freeze_progressive_bom matched no lines to freeze".into(),
        ));
    }

    let payload = BomFrozenPayload {
        project_id: project.id.clone(),
        revision: new_revision.clone(),
        git_commit: git_commit.clone(),
        frozen_line_nos: frozen_line_nos.clone(),
        superseded_line_nos: superseded_line_nos.clone(),
        added_lines: added_lines.clone(),
    };
    let env = EventEnvelope::new(
        project.company.clone(),
        Some(project.plant.clone()),
        &actor.id,
        writer_id,
        "wbs",
        project.root_wbs.as_str(),
        "wbs.bom_frozen",
        serde_json::to_value(&payload)?,
    )
    .with_git_commit(git_commit.clone());

    let appended = store.append(&[env])?;
    let wbs_event = appended
        .into_iter()
        .next()
        .ok_or_else(|| ErpError::Storage("wbs.bom_frozen not appended".into()))?;

    // Apply mutations after persistence succeeds.
    for sup in supersessions {
        if let Some(old) = project.progressive_bom.line_mut(sup.old_line_no) {
            old.maturity = BomLineMaturity::Superseded;
            old.superseded_by_line = Some(sup.replacement_line.line_no);
        }
    }
    for line in &mut project.progressive_bom.lines {
        if frozen_line_nos.contains(&line.line_no) && line.maturity != BomLineMaturity::Superseded {
            line.maturity = BomLineMaturity::EngineeredFrozen;
            line.frozen_git_commit = Some(git_commit.clone());
        }
    }
    for rep in added_lines {
        project.progressive_bom.lines.push(rep);
    }
    project.progressive_bom.revision = new_revision.clone();
    project.progressive_bom.git_commit = Some(git_commit.clone());
    project.git_commit = Some(git_commit.clone());

    Ok(BomFreezeResult {
        project_id: project.id.clone(),
        revision: new_revision,
        git_commit,
        frozen_line_nos,
        superseded_line_nos,
        wbs_event,
    })
}

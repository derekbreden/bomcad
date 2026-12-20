use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};

use bomcad_erp_core::allocation::Weights;
use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, CompanyCode, CostCenter, Currency, Dimension, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine,
    LotId, Money, PartId, PeriodStatus, Permission, PlantId, Qty, SerialNo, WbsId, accounts,
};

use crate::projection::StockLedger;
use crate::types::{
    BatchDates, BatchDatesRecordedPayload, CostLayer, InventoryClass, LayerDelta, LedgerPolicy,
    MovementRequest, MovementType, PartValuationConfig, PostMovementResult, ReservationDelta,
    StandardCostRevaluationCommand, StockBucket, StockEventPayload, StockKey, ValuationMethod,
};

pub mod opening;

/// Atomic MATDOC + ACDOCA posting and reversal service.
pub struct LedgerService;

type BuiltMovement = (
    StockEventPayload,
    Option<Vec<JournalLine>>,
    Option<(AccountCode, Money)>,
);

struct DepletionOutcome {
    depleted_qty: Decimal,
    total_value: Decimal,
    layer_deltas: Vec<LayerDelta>,
    reservation_deltas: Vec<ReservationDelta>,
    consumed_slices: Vec<(CostLayer, Decimal, Decimal)>,
    inventory_class: InventoryClass,
    credit_by_account: BTreeMap<AccountCode, Decimal>,
}

const UOM_DUST_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 12); // 1e-12 base units

fn validate_shelf_count(count: Qty) -> ErpResult<()> {
    if count.unit.dimension() == Dimension::Count && !count.value.fract().is_zero() {
        return Err(ErpError::Validation(
            "Enter a whole quantity for this item.".into(),
        ));
    }
    if count.value.normalize().scale() > 6 {
        return Err(ErpError::Validation(
            "Enter the stock count with at most six decimal places.".into(),
        ));
    }
    Ok(())
}

fn check_single_period_writable(
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    period: FiscalPeriod,
) -> ErpResult<()> {
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("period".to_string()),
        aggregate_id: Some(period.key()),
        ..Default::default()
    })?;

    let mut status = PeriodStatus::Open;
    for ev in events {
        status = bomcad_erp_core::apply_period_event(status, &ev.event_type, &ev.payload);
    }

    match status {
        PeriodStatus::Open => Ok(()),
        PeriodStatus::SoftClosed if actor.has_permission(Permission::ClosePeriod) => Ok(()),
        PeriodStatus::SoftClosed | PeriodStatus::Closed => Err(ErpError::ClosedPeriod {
            company: company.to_string(),
            period: period.key(),
        }),
    }
}

/// Enforces Closed and SoftClosed fiscal period locks recorded under `aggregate_type = "period"`,
/// including blocking December postings once year-end Period 13 is Closed/SoftClosed.
fn ensure_period_writable_for_stock(
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    posting_date: NaiveDate,
) -> ErpResult<()> {
    let period = FiscalPeriod::from_date(posting_date);
    check_single_period_writable(store, actor, company, period)?;
    if period.period == 12 {
        let p13 = FiscalPeriod::new(period.year, 13)?;
        check_single_period_writable(store, actor, company, p13)?;
    }
    Ok(())
}

/// Prevents switching a part's ValuationMethod family (Fifo <-> MovingAverage <-> StandardCost)
/// while positive on-hand stock remains, avoiding mixed/zombie cost layers. When
/// `enforce_standard_cost_match` is true (receipts / positive gains valuing stock from policy),
/// also forbids drifting `StandardCost` unit cost on non-zero stock without running MR21 first.
fn ensure_valuation_method_compatible(
    ledger: &StockLedger,
    part_id: &PartId,
    method: ValuationMethod,
    enforce_standard_cost_match: bool,
) -> ErpResult<()> {
    for pos in ledger.positions() {
        if &pos.key.part_id == part_id && pos.on_hand > Decimal::ZERO {
            if std::mem::discriminant(&pos.valuation_method) != std::mem::discriminant(&method) {
                return Err(ErpError::Validation(format!(
                    "cannot switch valuation method for part '{}' from {:?} to {:?} while on_hand={} > 0 in {:?} at {}/{}; drain existing stock first",
                    part_id,
                    pos.valuation_method,
                    method,
                    pos.on_hand,
                    pos.key.bucket,
                    pos.key.plant,
                    pos.key.storage_location
                )));
            }
            if enforce_standard_cost_match
                && let (
                    ValuationMethod::StandardCost {
                        standard_unit_cost: existing_std,
                    },
                    ValuationMethod::StandardCost {
                        standard_unit_cost: incoming_std,
                    },
                ) = (pos.valuation_method, method)
                && existing_std != incoming_std
            {
                return Err(ErpError::Validation(format!(
                    "cannot change standard cost for part '{}' from {} to {} while on_hand={} > 0 in {:?} at {}/{}; run LedgerService::revalue_standard_cost (MR21) first",
                    part_id,
                    existing_std,
                    incoming_std,
                    pos.on_hand,
                    pos.key.bucket,
                    pos.key.plant,
                    pos.key.storage_location
                )));
            }
        }
    }
    Ok(())
}

/// Rejects posting any stock movement whose `posting_date` predates an active (unreversed)
/// `StandardCostRevaluation` (MR21) on any affected stock key.
fn ensure_not_backdated_before_active_mr21(
    ledger: &StockLedger,
    payload: &StockEventPayload,
    posting_date: NaiveDate,
) -> ErpResult<()> {
    let touched_keys: BTreeSet<&StockKey> =
        payload.layer_deltas.iter().map(|d| &d.stock_key).collect();
    if touched_keys.is_empty() {
        return Ok(());
    }
    for (h_ev, h_payload) in ledger.stock_history() {
        if h_payload.movement_type != MovementType::StandardCostRevaluation
            || ledger.is_event_reversed(h_ev.id)
        {
            continue;
        }
        if posting_date < h_payload.posting_date
            && h_payload
                .layer_deltas
                .iter()
                .any(|d| touched_keys.contains(&d.stock_key))
        {
            return Err(ErpError::Validation(format!(
                "cannot post backdated {:?} movement for part '{}' on {} earlier than active standard-cost revaluation (MR21) '{}' on {}",
                payload.movement_type, payload.part_id, posting_date, h_ev.id, h_payload.posting_date
            )));
        }
    }
    Ok(())
}

/// Rejects backdating a stock movement or MR21 standard-cost revaluation earlier than a subsequent
/// unreversed stock movement on any affected stock key (or on the same work order's WIP),
/// preventing backdated depletions/revaluations from consuming or revaluing future-dated receipts
/// into an earlier fiscal period.
fn ensure_not_backdated_before_subsequent_movements(
    ledger: &StockLedger,
    payload: &StockEventPayload,
    posting_date: NaiveDate,
) -> ErpResult<()> {
    let mut touched_keys: BTreeSet<&StockKey> =
        payload.layer_deltas.iter().map(|d| &d.stock_key).collect();
    touched_keys.extend(payload.reservation_deltas.iter().map(|r| &r.stock_key));

    let wip_order_key: Option<&str> = if !payload.wip_delta.is_zero() {
        Some(
            payload
                .order_id
                .as_deref()
                .unwrap_or(payload.reference.as_str()),
        )
    } else {
        None
    };

    let is_mr21 = payload.movement_type == MovementType::StandardCostRevaluation;
    if touched_keys.is_empty() && wip_order_key.is_none() && !is_mr21 {
        return Ok(());
    }

    for (h_ev, h_payload) in ledger.stock_history() {
        if ledger.is_event_reversed(h_ev.id) {
            continue;
        }
        if h_payload.posting_date <= posting_date {
            continue;
        }
        let touches_key = h_payload
            .layer_deltas
            .iter()
            .any(|d| touched_keys.contains(&d.stock_key))
            || h_payload
                .reservation_deltas
                .iter()
                .any(|r| touched_keys.contains(&r.stock_key));
        let mr21_same_part = is_mr21
            && h_payload.part_id == payload.part_id
            && !h_payload.layer_deltas.is_empty();
        if touches_key || mr21_same_part {
            return Err(ErpError::Validation(format!(
                "cannot post backdated {:?} movement for part '{}' on {} earlier than subsequent unreversed {:?} movement '{}' on {}",
                payload.movement_type,
                payload.part_id,
                posting_date,
                h_payload.movement_type,
                h_ev.id,
                h_payload.posting_date
            )));
        }
        if let Some(order_key) = wip_order_key
            && !h_payload.wip_delta.is_zero()
            && h_payload
                .order_id
                .as_deref()
                .unwrap_or(h_payload.reference.as_str())
                == order_key
        {
            return Err(ErpError::Validation(format!(
                "cannot post backdated {:?} WIP movement for order '{}' on {} earlier than subsequent unreversed {:?} movement '{}' on {}",
                payload.movement_type,
                order_key,
                posting_date,
                h_payload.movement_type,
                h_ev.id,
                h_payload.posting_date
            )));
        }
    }
    Ok(())
}

struct ReceiptValuation {
    inv_value_func: Decimal,
    actual_value_func: Decimal,
    actual_value_tx: Decimal,
    variance_func: Decimal,
    layer_delta: LayerDelta,
}

/// Validated, balanced movement events prepared for single-batch atomic commit
/// (either directly via [`LedgerService::post_movement`] or composed with other
/// aggregate events such as `po.received` via [`EventStore::append_expected_all`]).
#[derive(Debug, Clone)]
pub struct PreparedMovement {
    pub stock_event_id: EventId,
    pub journal_event_id: Option<EventId>,
    pub events: Vec<EventEnvelope>,
    pub journal_entry: Option<JournalEntry>,
    pub base_qty: Qty,
    pub total_value: Money,
    pub variance: Option<(AccountCode, Money)>,
    /// `aggregate_id` for the `stock` stream (used for `append_expected_all` version checks).
    pub stock_aggregate_id: String,
    /// Exact event count across `aggregate_type = "stock", aggregate_id = stock_aggregate_id`
    /// observed when preparing this movement.
    pub stock_expected_version: u64,
}

/// Validated multi-slice STO rescue (`641` + `101-STO` intra-company or intercompany) prepared
/// for a single atomic [`EventStore::append_expected_all`] commit with zero `1390` stranding window.
#[derive(Debug, Clone)]
pub struct PreparedStoRescue {
    pub events: Vec<EventEnvelope>,
    pub ship_event_ids: Vec<EventId>,
    pub receive_event_ids: Vec<EventId>,
    pub journal_ids: Vec<String>,
    pub stock_aggregate_id: String,
    pub stock_expected_version: u64,
}

impl LedgerService {
    /// Enforces RBAC, validates stock availability & UoM conversion, computes exact valuation and
    /// cost-layer deltas, builds a balanced Universal Journal entry (`ACDOCA`), and prepares
    /// the ready-to-commit `stock.*` and `journal.posted` envelopes WITHOUT appending to `store`.
    ///
    /// Callers composing multi-aggregate atomic commits (such as PO Goods Receipt across `po`,
    /// `stock`, and `journal`) can append `prepared.events` together with domain events in a
    /// single [`EventStore::append_expected_all`] transaction.
    pub fn prepare_movement_with_ids(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        movement: MovementRequest,
        stock_event_id_override: Option<EventId>,
        journal_event_id_override: Option<EventId>,
    ) -> ErpResult<PreparedMovement> {
        let (ledger, stock_aggregate_id, stock_expected_version) =
            Self::movement_snapshot(store, &movement)?;
        Self::prepare_movement_on_ledger(
            store,
            &ledger,
            actor,
            policy,
            movement,
            stock_event_id_override,
            journal_event_id_override,
            stock_aggregate_id,
            stock_expected_version,
            JournalNumbers::Next(&[]),
        )
    }

    fn stock_version(store: &dyn EventStore, part: &str) -> ErpResult<u64> {
        Ok(store.query(&EventFilter {
            aggregate_type: Some("stock".to_string()),
            aggregate_id: Some(part.to_owned()),
            ..Default::default()
        })?.len() as u64)
    }

    fn movement_snapshot(
        store: &dyn EventStore,
        movement: &MovementRequest,
    ) -> ErpResult<(StockLedger, String, u64)> {
        // Read the stream version before projection so an intervening write invalidates the count.
        let stock_aggregate_id = movement.part_id.as_str().to_string();
        let stock_expected_version = Self::stock_version(store, &stock_aggregate_id)?;
        let ledger = StockLedger::project(store, &movement.company)?;
        Ok((ledger, stock_aggregate_id, stock_expected_version))
    }

    /// Permission required to post a given stock movement type.
    /// Counts, shrinkage/scrap write-offs, internal use, opening stock, cost revaluations,
    /// and reversals require `Permission::AdjustStock` so counter cashiers cannot write off stock.
    pub fn required_movement_permission(movement_type: MovementType) -> Permission {
        match movement_type {
            MovementType::CycleCountAdjustment
            | MovementType::Scrap
            | MovementType::InternalUse
            | MovementType::OpeningStock
            | MovementType::LandedCostCapitalization
            | MovementType::StandardCostRevaluation
            | MovementType::Reversal => Permission::AdjustStock,
            _ => Permission::PostStock,
        }
    }

    /// None means the observed shelf balance no longer matches the selected stock.
    pub(crate) fn post_observed_count(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        movement: MovementRequest,
        expected_on_hand: Decimal,
        expected_reserved: Option<Decimal>,
    ) -> ErpResult<Option<PostMovementResult>> {
        Authorizer::check(
            actor,
            Self::required_movement_permission(movement.movement_type),
            &movement.company,
            Some(&movement.plant),
        )?;
        let (ledger, part, version) = Self::movement_snapshot(store, &movement)?;
        let key = StockKey::new(
            movement.company.clone(),
            movement.plant.clone(),
            movement.storage_location.clone(),
            movement.part_id.clone(),
            movement.bucket.clone(),
            movement.lot_id.clone(),
            movement.serial_no.clone(),
        );
        let position = ledger.position(&key);
        let (on_hand, reserved) = position
            .map(|p| (p.on_hand, p.reserved))
            .unwrap_or_default();
        if on_hand != expected_on_hand || expected_reserved.is_some_and(|r| r != reserved) {
            return Ok(None);
        }
        if movement.movement_type == MovementType::CycleCountAdjustment {
            let config = policy.part_config(&movement.company, &movement.part_id);
            if let Some(shelf) = position
                && shelf.base_unit != config.base_unit
                && !shelf.on_hand.is_zero()
            {
                return Err(ErpError::Validation(format!(
                    "Check the unit for {part}. The shelf uses {} and the catalog uses {}.",
                    shelf.base_unit, config.base_unit
                )));
            }
            let change = config.to_base_qty(movement.qty)?;
            validate_shelf_count(Qty::new(on_hand, change.unit).checked_add(change)?)?;
        }
        let prepared = Self::prepare_movement_on_ledger(
            store,
            &ledger,
            actor,
            policy,
            movement,
            None,
            None,
            part,
            version,
            JournalNumbers::Next(&[]),
        )?;
        match Self::commit_movement(store, prepared) {
            Ok(result) => Ok(Some(result)),
            Err(ErpError::ConcurrencyConflict { aggregate, .. })
                if aggregate.starts_with("stock:") =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_movement_on_ledger(
        store: &dyn EventStore,
        ledger: &StockLedger,
        actor: &Actor,
        policy: &LedgerPolicy,
        movement: MovementRequest,
        stock_event_id_override: Option<EventId>,
        journal_event_id_override: Option<EventId>,
        stock_aggregate_id: String,
        stock_expected_version: u64,
        journal_numbers: JournalNumbers<'_>,
    ) -> ErpResult<PreparedMovement> {
        if movement.movement_type == MovementType::Reversal {
            return Err(ErpError::Validation(
                "prepare_movement_with_ids does not handle MovementType::Reversal; use LedgerService::reverse_movement"
                    .into(),
            ));
        }
        if movement.movement_type == MovementType::StandardCostRevaluation {
            return Err(ErpError::Validation(
                "use LedgerService::revalue_standard_cost for standard-cost inventory revaluation"
                    .into(),
            ));
        }

        // 1. RBAC enforcement on primary company & plant
        let required_perm = Self::required_movement_permission(movement.movement_type);
        Authorizer::check(
            actor,
            required_perm,
            &movement.company,
            Some(&movement.plant),
        )?;

        let is_intercompany_sto_receive = movement.movement_type == MovementType::StoReceive
            && movement
                .partner_company
                .as_ref()
                .is_some_and(|p| p != &movement.company);
        let is_intercompany_sto_ship = movement.movement_type == MovementType::StoShip
            && movement
                .partner_company
                .as_ref()
                .is_some_and(|p| p != &movement.company);

        if is_intercompany_sto_receive {
            return Err(ErpError::Validation(
                "prepare_movement_with_ids does not handle intercompany StoReceive; use LedgerService::post_movement"
                    .into(),
            ));
        }

        if let Some(dp) = &movement.dest_plant
            && !is_intercompany_sto_ship
        {
            Authorizer::check(actor, Permission::PostStock, &movement.company, Some(dp))?;
        }
        if matches!(
            movement.movement_type,
            MovementType::StoReceive | MovementType::ReceiveFromSubcontractor
        ) && let Some(src_plant) = &movement.source_plant
        {
            Authorizer::check(
                actor,
                Permission::PostStock,
                &movement.company,
                Some(src_plant),
            )?;
        }

        // 1b. Fiscal period lock enforcement (Closed / SoftClosed)
        ensure_period_writable_for_stock(store, actor, &movement.company, movement.posting_date)?;

        // 2. Part policy, currency & UoM conversion via Qty::convert_to
        let part_cfg = policy.part_config(&movement.company, &movement.part_id);
        let func_ccy = policy.functional_currency(&movement.company);
        let tx_ccy = movement.currency.unwrap_or(func_ccy);

        if let ValuationMethod::StandardCost { standard_unit_cost } = part_cfg.valuation_method
            && standard_unit_cost < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "standard_unit_cost for part '{}' cannot be negative",
                movement.part_id
            )));
        }
        if let Some(uc) = movement.unit_cost
            && uc < Decimal::ZERO
        {
            return Err(ErpError::Validation("unit_cost cannot be negative".into()));
        }
        if let Some(fee) = movement.service_fee_total
            && fee < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "service_fee_total cannot be negative".into(),
            ));
        }

        let base_qty = if movement.movement_type == MovementType::LandedCostCapitalization {
            Qty::new(Decimal::ZERO, part_cfg.base_unit)
        } else {
            part_cfg.to_base_qty(movement.qty)?
        };
        match movement.movement_type {
            MovementType::CycleCountAdjustment => {
                if base_qty.value.is_zero() {
                    return Err(ErpError::Validation(
                        "cycle-count adjustment quantity must be non-zero".into(),
                    ));
                }
            }
            MovementType::LandedCostCapitalization => {}
            _ => {
                if base_qty.value <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "movement {:?} requires positive quantity, got {}",
                        movement.movement_type, base_qty
                    )));
                }
            }
        }
        if movement.movement_type != MovementType::LandedCostCapitalization
            && movement.serial_no.is_some()
            && base_qty.value.abs() != Decimal::ONE
        {
            return Err(ErpError::Validation(format!(
                "serialized movement must have base quantity of 1, got {}",
                base_qty
            )));
        }

        // 3. Validate valuation compatibility and determine monotonic timestamp on `ledger`
        let enforce_std_match = matches!(
            movement.movement_type,
            MovementType::GoodsReceiptPo
                | MovementType::OpeningStock
                | MovementType::GoodsReceiptFromOrder
                | MovementType::ByProductReceipt531
        ) || (movement.movement_type == MovementType::CycleCountAdjustment
            && base_qty.value > Decimal::ZERO);
        ensure_valuation_method_compatible(
            ledger,
            &movement.part_id,
            part_cfg.valuation_method,
            enforce_std_match,
        )?;
        let occurred_at = resolve_occurred_at(ledger, movement.posting_date, movement.occurred_at);

        let fx_rate = resolve_fx_rate(policy, tx_ccy, func_ccy, movement.posting_date, movement.fx_rate)?;
        let stock_event_id = stock_event_id_override.unwrap_or_else(EventId::now);
        let journal_event_id = if movement.movement_type.is_financial()
            && !movement.bucket.is_vendor_consignment_k()
        {
            Some(journal_event_id_override.unwrap_or_else(EventId::now))
        } else {
            None
        };

        let (payload, journal_lines, variance) = match movement.movement_type {
            MovementType::GoodsReceiptPo => Self::build_goods_receipt_po(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                tx_ccy,
                func_ccy,
                fx_rate,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::GoodsIssueToOrder | MovementType::InternalUse => Self::build_goods_issue(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                journal_event_id,
            )?,
            MovementType::GoodsReceiptFromOrder => Self::build_goods_receipt_from_order(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                tx_ccy,
                func_ccy,
                fx_rate,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::ByProductReceipt531 => Self::build_by_product_receipt_531(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                tx_ccy,
                func_ccy,
                fx_rate,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::StorageTransfer => Self::build_storage_transfer(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::PlantTransfer => Self::build_plant_transfer(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::StoShip => Self::build_sto_ship(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::StoReceive => Self::build_intracompany_sto_receive(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::SalesDelivery => Self::build_sales_delivery(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                journal_event_id,
            )?,
            MovementType::Scrap => Self::build_scrap(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                journal_event_id,
            )?,
            MovementType::OpeningStock | MovementType::CycleCountAdjustment => Self::build_stock_count(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                tx_ccy,
                func_ccy,
                fx_rate,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::MoveToQuarantine => Self::build_move_to_quarantine(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::ReleaseFromQuarantine => Self::build_release_from_quarantine(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::Reserve => Self::build_reserve(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
            )?,
            MovementType::Unreserve => Self::build_unreserve(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
            )?,
            MovementType::TransferToSubcontractor => Self::build_transfer_to_subcontractor(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                func_ccy,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::ReceiveFromSubcontractor => Self::build_receive_from_subcontractor(
                ledger,
                &part_cfg,
                &movement,
                base_qty,
                tx_ccy,
                func_ccy,
                fx_rate,
                occurred_at,
                stock_event_id,
                journal_event_id,
            )?,
            MovementType::LandedCostCapitalization => Self::build_landed_cost_capitalization(
                ledger,
                &part_cfg,
                &movement,
                tx_ccy,
                func_ccy,
                fx_rate,
                journal_event_id,
            )?,
            MovementType::StandardCostRevaluation | MovementType::Reversal => {
                unreachable!("handled above")
            }
        };

        let journal_entry = match journal_lines {
            Some(lines) => {
                let voucher_id = match journal_numbers {
                    JournalNumbers::Next(reserved) => next_sequential_journal_id(
                        store, &[ledger], reserved, "JE", movement.posting_date,
                    )?,
                    JournalNumbers::Batch(sequence) => sequence.issue()?,
                };
                Some(make_journal_entry(
                    voucher_id,
                    &movement.company,
                    movement.posting_date,
                    &movement.reference,
                    stock_event_id,
                    &actor.id,
                    lines,
                ))
            }
            None => None,
        };

        ensure_not_backdated_before_active_mr21(ledger, &payload, movement.posting_date)?;
        ensure_not_backdated_before_subsequent_movements(ledger, &payload, movement.posting_date)?;

        let total_value = Money::new(payload.total_value, func_ccy);

        let mut stock_env = EventEnvelope::new(
            movement.company.clone(),
            Some(movement.plant.clone()),
            actor.id.clone(),
            policy.writer_id.clone(),
            "stock",
            movement.part_id.as_str(),
            movement.movement_type.event_type(),
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        stock_env.id = stock_event_id;
        stock_env.git_commit = movement.git_commit.clone();
        stock_env.correlation_id = movement.correlation_id.clone();

        let mut batch = vec![stock_env];
        if let (Some(je), Some(je_id)) = (&journal_entry, journal_event_id) {
            je.validate_balanced()?;
            let mut je_env = EventEnvelope::new(
                movement.company.clone(),
                Some(movement.plant.clone()),
                actor.id.clone(),
                policy.writer_id.clone(),
                "journal",
                je.id.clone(),
                "journal.posted",
                serde_json::to_value(je)?,
            )
            .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
            je_env.id = je_id;
            je_env.causation_id = Some(stock_event_id);
            je_env.git_commit = movement.git_commit.clone();
            je_env.correlation_id = movement.correlation_id.clone();
            batch.push(je_env);
        }

        Ok(PreparedMovement {
            stock_event_id,
            journal_event_id,
            events: batch,
            journal_entry,
            base_qty: Qty::new(payload.base_qty, payload.base_unit),
            total_value,
            variance,
            stock_aggregate_id,
            stock_expected_version,
        })
    }

    /// Prepares a multi-slice STO rescue (`641` + `101-STO`, intra-company or intercompany) in
    /// memory against cloned [`StockLedger`] projections so the caller can commit ALL ship and
    /// receive stock + journal events in ONE atomic [`EventStore::append_expected_all`] call,
    /// eliminating any `1390 InTransit` stranding window on crash or I/O failure.
    pub fn prepare_sto_rescue_batch(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        pairs: Vec<(MovementRequest, MovementRequest)>,
    ) -> ErpResult<PreparedStoRescue> {
        if pairs.is_empty() {
            return Err(ErpError::Validation(
                "STO rescue batch must contain at least one ship/receive pair".into(),
            ));
        }
        let from_company = pairs[0].0.company.clone();
        let to_company = pairs[0].1.company.clone();
        let part_id = pairs[0].0.part_id.clone();
        let is_intercompany = from_company != to_company;

        for (ship_req, recv_req) in &pairs {
            if ship_req.movement_type != MovementType::StoShip
                || recv_req.movement_type != MovementType::StoReceive
            {
                return Err(ErpError::Validation(
                    "STO rescue batch pairs must be (StoShip, StoReceive)".into(),
                ));
            }
            if ship_req.company != from_company
                || recv_req.company != to_company
                || ship_req.part_id != part_id
                || recv_req.part_id != part_id
            {
                return Err(ErpError::Validation(
                    "all STO rescue batch pairs must share the same part_id and (from_company, to_company)"
                        .into(),
                ));
            }
        }

        let stock_aggregate_id = part_id.as_str().to_string();
        let stock_expected_version = Self::stock_version(store, &stock_aggregate_id)?;

        let mut sender_ledger = StockLedger::project(store, &from_company)?;
        let mut recv_ledger = if is_intercompany {
            Some(StockLedger::project(store, &to_company)?)
        } else {
            None
        };

        let mut all_events = Vec::new();
        let mut ship_event_ids = Vec::with_capacity(pairs.len());
        let mut receive_event_ids = Vec::with_capacity(pairs.len());
        let mut journal_ids = Vec::new();

        for (ship_req, recv_req) in pairs {
            // 1. Prepare 641 StoShip against current in-memory sender_ledger
            let prepared_ship = Self::prepare_movement_on_ledger(
                store,
                &sender_ledger,
                actor,
                policy,
                ship_req,
                None,
                None,
                stock_aggregate_id.clone(),
                stock_expected_version,
                JournalNumbers::Next(&journal_ids),
            )?;
            for ev in &prepared_ship.events {
                sender_ledger.apply_envelope(ev)?;
            }
            ship_event_ids.push(prepared_ship.stock_event_id);
            if let Some(je) = &prepared_ship.journal_entry
                && !journal_ids.contains(&je.id)
            {
                journal_ids.push(je.id.clone());
            }
            all_events.extend(prepared_ship.events);

            // 2. Prepare paired 101-STO StoReceive against updated in-memory ledger(s)
            if is_intercompany {
                let recv_co = recv_req.company.clone();
                let src_plant = recv_req.source_plant.as_ref().unwrap_or(&recv_req.plant);
                Authorizer::check(actor, Permission::PostStock, &recv_co, Some(&recv_req.plant))?;
                Authorizer::check(actor, Permission::PostStock, &from_company, Some(src_plant))?;
                ensure_period_writable_for_stock(store, actor, &recv_co, recv_req.posting_date)?;
                ensure_period_writable_for_stock(
                    store,
                    actor,
                    &from_company,
                    recv_req.posting_date,
                )?;

                let recv_part_cfg = policy.part_config(&recv_co, &recv_req.part_id);
                if let ValuationMethod::StandardCost { standard_unit_cost } =
                    recv_part_cfg.valuation_method
                    && standard_unit_cost < Decimal::ZERO
                {
                    return Err(ErpError::Validation(format!(
                        "standard_unit_cost for part '{}' cannot be negative",
                        recv_req.part_id
                    )));
                }
                if let Some(uc) = recv_req.unit_cost
                    && uc < Decimal::ZERO
                {
                    return Err(ErpError::Validation("unit_cost cannot be negative".into()));
                }
                let base_qty = recv_part_cfg.to_base_qty(recv_req.qty)?;
                if base_qty.value <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "movement {:?} requires positive quantity, got {}",
                        recv_req.movement_type, base_qty
                    )));
                }
                if recv_req.serial_no.is_some() && base_qty.value.abs() != Decimal::ONE {
                    return Err(ErpError::Validation(format!(
                        "serialized movement must have base quantity of 1, got {}",
                        base_qty
                    )));
                }
                let r_ledger = recv_ledger.as_mut().expect("intercompany recv_ledger");
                ensure_valuation_method_compatible(
                    r_ledger,
                    &recv_req.part_id,
                    recv_part_cfg.valuation_method,
                    true,
                )?;
                let recv_occurred_at =
                    resolve_occurred_at(r_ledger, recv_req.posting_date, recv_req.occurred_at);
                let (ic_events, ic_recv_id, _recv_je, _inv_val, _var_out) =
                    Self::prepare_intercompany_sto_receive_on_ledgers(
                        store,
                        actor,
                        policy,
                        &sender_ledger,
                        r_ledger,
                        &recv_part_cfg,
                        recv_req,
                        base_qty,
                        recv_occurred_at,
                        &journal_ids,
                    )?;
                for ev in &ic_events {
                    sender_ledger.apply_envelope(ev)?;
                    r_ledger.apply_envelope(ev)?;
                    if ev.aggregate_type == "journal" && !journal_ids.contains(&ev.aggregate_id) {
                        journal_ids.push(ev.aggregate_id.clone());
                    }
                }
                receive_event_ids.push(ic_recv_id);
                all_events.extend(ic_events);
            } else {
                let prepared_recv = Self::prepare_movement_on_ledger(
                    store,
                    &sender_ledger,
                    actor,
                    policy,
                    recv_req,
                    None,
                    None,
                    stock_aggregate_id.clone(),
                    stock_expected_version,
                    JournalNumbers::Next(&journal_ids),
                )?;
                for ev in &prepared_recv.events {
                    sender_ledger.apply_envelope(ev)?;
                    if ev.aggregate_type == "journal" && !journal_ids.contains(&ev.aggregate_id) {
                        journal_ids.push(ev.aggregate_id.clone());
                    }
                }
                receive_event_ids.push(prepared_recv.stock_event_id);
                all_events.extend(prepared_recv.events);
            }
        }

        Ok(PreparedStoRescue {
            events: all_events,
            ship_event_ids,
            receive_event_ids,
            journal_ids,
            stock_aggregate_id,
            stock_expected_version,
        })
    }

    /// Enforces RBAC, validates stock availability & UoM conversion, computes exact valuation and
    /// cost-layer deltas, builds a balanced Universal Journal entry (`ACDOCA`), and atomically
    /// appends both the `stock.*` event(s) and `journal.posted` event(s) to `store`.
    pub fn post_movement(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        movement: MovementRequest,
    ) -> ErpResult<PostMovementResult> {
        if movement.movement_type == MovementType::Reversal {
            let orig_id = movement.reverses_event_id.ok_or_else(|| {
                ErpError::Validation(
                    "MovementType::Reversal requires reverses_event_id; or call LedgerService::reverse_movement"
                        .into(),
                )
            })?;
            let reason = movement
                .reason
                .unwrap_or_else(|| format!("reversal of {orig_id}"));
            return Self::reverse_movement(store, actor, orig_id, reason, movement.posting_date);
        }
        if movement.movement_type == MovementType::StandardCostRevaluation {
            return Err(ErpError::Validation(
                "use LedgerService::revalue_standard_cost for standard-cost inventory revaluation"
                    .into(),
            ));
        }

        if movement.movement_type == MovementType::StoReceive
            && let Some(sender_co) = movement
                .partner_company
                .as_ref()
                .filter(|p| *p != &movement.company)
        {
            Authorizer::check(
                actor,
                Permission::PostStock,
                &movement.company,
                Some(&movement.plant),
            )?;
            let src_plant = movement.source_plant.as_ref().unwrap_or(&movement.plant);
            Authorizer::check(actor, Permission::PostStock, sender_co, Some(src_plant))?;
            ensure_period_writable_for_stock(store, actor, &movement.company, movement.posting_date)?;
            ensure_period_writable_for_stock(store, actor, sender_co, movement.posting_date)?;

            let part_cfg = policy.part_config(&movement.company, &movement.part_id);
            if let ValuationMethod::StandardCost { standard_unit_cost } = part_cfg.valuation_method
                && standard_unit_cost < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "standard_unit_cost for part '{}' cannot be negative",
                    movement.part_id
                )));
            }
            if let Some(uc) = movement.unit_cost
                && uc < Decimal::ZERO
            {
                return Err(ErpError::Validation("unit_cost cannot be negative".into()));
            }
            let base_qty = part_cfg.to_base_qty(movement.qty)?;
            if base_qty.value <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "movement {:?} requires positive quantity, got {}",
                    movement.movement_type, base_qty
                )));
            }
            if movement.serial_no.is_some() && base_qty.value.abs() != Decimal::ONE {
                return Err(ErpError::Validation(format!(
                    "serialized movement must have base quantity of 1, got {}",
                    base_qty
                )));
            }
            let (ledger, part, version) = Self::movement_snapshot(store, &movement)?;
            ensure_valuation_method_compatible(
                &ledger,
                &movement.part_id,
                part_cfg.valuation_method,
                true,
            )?;
            let occurred_at = resolve_occurred_at(&ledger, movement.posting_date, movement.occurred_at);
            return Self::post_intercompany_sto_receive(
                store,
                actor,
                policy,
                &ledger,
                &part_cfg,
                movement,
                base_qty,
                occurred_at,
                (&part, version),
            );
        }

        let mut retries = 2;
        loop {
            let prepared = Self::prepare_movement_with_ids(
                store, actor, policy, movement.clone(), None, None,
            )?;
            match Self::commit_movement(store, prepared) {
                Err(ErpError::ConcurrencyConflict { aggregate, .. })
                    if retries > 0 && aggregate.starts_with("stock:")
                        && movement.movement_type != MovementType::CycleCountAdjustment =>
                {
                    retries -= 1;
                }
                result => return result,
            }
        }
    }

    fn commit_movement(
        store: &dyn EventStore,
        mut prepared: PreparedMovement,
    ) -> ErpResult<PostMovementResult> {
        let appended = append_with_unique_journal_ids(
            store,
            &mut prepared.events,
            prepared.journal_entry.as_mut(),
            "JE",
            (&prepared.stock_aggregate_id, prepared.stock_expected_version),
        )?;
        let stock_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "stock")
            .cloned()
            .collect();
        let journal_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "journal")
            .cloned()
            .collect();

        Ok(PostMovementResult {
            stock_event_id: prepared.stock_event_id,
            stock_events,
            journal_events,
            journal_entry: prepared.journal_entry,
            base_qty: prepared.base_qty,
            total_value: prepared.total_value,
            variance: prepared.variance,
        })
    }

    /// Records SAP `MCHA` batch expiry (`VFDAT`) and/or manufacture (`HSDAT`) dates for
    /// `(company, plant, part_id, lot_id)` via an append-only `stock.batch_dates_recorded` event.
    #[allow(clippy::too_many_arguments)]
    pub fn record_batch_dates(
        store: &dyn EventStore,
        actor: &Actor,
        writer_id: &str,
        company: CompanyCode,
        plant: PlantId,
        part_id: PartId,
        lot_id: LotId,
        dates: BatchDates,
        posting_date: NaiveDate,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::PostStock, &company, Some(&plant))?;
        if dates.vfdat.is_none() && dates.hsdat.is_none() {
            return Err(ErpError::Validation(
                "record_batch_dates requires at least one of vfdat or hsdat".into(),
            ));
        }
        if let (Some(hsdat), Some(vfdat)) = (dates.hsdat, dates.vfdat)
            && vfdat < hsdat
        {
            return Err(ErpError::Validation(format!(
                "batch expiry date vfdat ({vfdat}) cannot precede manufacture date hsdat ({hsdat})"
            )));
        }

        let ledger = StockLedger::project(store, &company)?;
        let occurred_at = resolve_occurred_at(&ledger, posting_date, None);
        let payload = BatchDatesRecordedPayload {
            company: company.clone(),
            plant: plant.clone(),
            part_id: part_id.clone(),
            lot_id: lot_id.clone(),
            vfdat: dates.vfdat,
            hsdat: dates.hsdat,
        };
        let agg_id = format!("{}/{}/{}", plant.as_str(), part_id.as_str(), lot_id.as_str());
        let env = EventEnvelope::new(
            company,
            Some(plant),
            &actor.id,
            writer_id,
            "stock",
            agg_id,
            "stock.batch_dates_recorded",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        let appended = store.append(&[env])?;
        Ok(appended[0].clone())
    }

    /// Atomically revalues every on-hand `StandardCost` (`STD:*`) layer of `cmd.part_id` in
    /// `cmd.company` to `cmd.new_standard_cost` (`SAP MR21 / CK40N`), emitting a paired
    /// `stock.revalued` MATDOC event and balanced `journal.posted` ACDOCA entry so inventory
    /// subledger and GL control accounts (`1300/1320/1330/1340/1390`) remain reconciled to `0.00`.
    pub fn revalue_standard_cost(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        cmd: StandardCostRevaluationCommand,
    ) -> ErpResult<PostMovementResult> {
        if cmd.new_standard_cost < Decimal::ZERO {
            return Err(ErpError::Validation(
                "new_standard_cost cannot be negative".into(),
            ));
        }
        if cmd.reference.trim().is_empty() {
            return Err(ErpError::Validation(
                "standard-cost revaluation reference must not be empty".into(),
            ));
        }
        if let Some(ref var_acct) = cmd.variance_account
            && matches!(
                var_acct.as_str(),
                accounts::INVENTORY_RAW
                    | accounts::INVENTORY_WIP
                    | accounts::INVENTORY_AT_SUBCONTRACTOR
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::INTERCOMPANY_IN_TRANSIT
            )
        {
            return Err(ErpError::Validation(format!(
                "standard-cost revaluation variance_account cannot be inventory control account '{}'",
                var_acct.as_str()
            )));
        }
        Authorizer::check(actor, Permission::PostJournal, &cmd.company, None)?;
        ensure_period_writable_for_stock(store, actor, &cmd.company, cmd.posting_date)?;

        let version = Self::stock_version(store, cmd.part_id.as_str())?;
        let ledger = StockLedger::project(store, &cmd.company)?;
        let func_ccy = policy.functional_currency(&cmd.company);
        let dp = func_ccy.minor_units();

        let mut matching_positions = Vec::new();
        for pos in ledger.positions() {
            if pos.key.part_id == cmd.part_id && pos.on_hand > Decimal::ZERO {
                if !matches!(pos.valuation_method, ValuationMethod::StandardCost { .. }) {
                    return Err(ErpError::Validation(format!(
                        "cannot standard-cost revalue part '{}' at {}/{}: valuation method is {:?}, expected StandardCost",
                        cmd.part_id, pos.key.plant, pos.key.storage_location, pos.valuation_method
                    )));
                }
                Authorizer::check(
                    actor,
                    Permission::AdjustStock,
                    &cmd.company,
                    Some(&pos.key.plant),
                )?;
                matching_positions.push(pos.clone());
            }
        }

        let stock_event_id = EventId::now();
        let occurred_at = resolve_occurred_at(&ledger, cmd.posting_date, None);
        let new_method = ValuationMethod::StandardCost {
            standard_unit_cost: cmd.new_standard_cost,
        };

        let mut layer_deltas = Vec::new();
        let mut by_account: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut total_qty = Decimal::ZERO;
        let mut total_delta = Decimal::ZERO;
        let mut base_unit = policy.part_config(&cmd.company, &cmd.part_id).base_unit;
        let mut inv_class = policy.part_config(&cmd.company, &cmd.part_id).inventory_class;
        let mut first_plant: Option<PlantId> = None;

        for pos in &matching_positions {
            base_unit = pos.base_unit;
            inv_class = pos.inventory_class;
            if first_plant.is_none() {
                first_plant = Some(pos.key.plant.clone());
            }
            let method_changed = pos.valuation_method != new_method;
            for layer in &pos.layers {
                if layer.remaining_qty <= Decimal::ZERO {
                    continue;
                }
                let layer_cls = layer.inventory_class.unwrap_or(pos.inventory_class);
                let acct = pos.key.bucket.inventory_account(layer_cls);
                total_qty += layer.remaining_qty;
                let scaled = layer
                    .remaining_qty
                    .checked_mul(cmd.new_standard_cost)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "standard-cost revaluation value overflow for part '{}' at {}/{}",
                            cmd.part_id, pos.key.plant, pos.key.storage_location
                        ))
                    })?;
                let new_val = round_money(scaled, dp);
                let delta = new_val - layer.remaining_value;
                if delta.is_zero() && !method_changed {
                    continue;
                }
                if !delta.is_zero() {
                    total_delta += delta;
                    *by_account.entry(acct.clone()).or_insert(Decimal::ZERO) += delta;
                }
                layer_deltas.push(LayerDelta {
                    stock_key: pos.key.clone(),
                    layer_id: layer.layer_id.clone(),
                    received_at: layer.received_at,
                    source_event_id: layer.source_event_id,
                    unit_cost: cmd.new_standard_cost,
                    qty_delta: Decimal::ZERO,
                    value_delta: delta,
                    currency: func_ccy,
                    base_unit: pos.base_unit,
                    inventory_class: layer_cls,
                    valuation_method: new_method,
                });
            }
        }

        if layer_deltas.is_empty() {
            return Ok(PostMovementResult {
                stock_event_id,
                stock_events: vec![],
                journal_events: vec![],
                journal_entry: None,
                base_qty: Qty::new(total_qty, base_unit),
                total_value: Money::zero(func_ccy),
                variance: None,
            });
        }

        let variance_account = cmd
            .variance_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::MFG_USAGE_VARIANCE));
        let mut je_lines = Vec::new();
        for (acct, delta) in &by_account {
            if delta.is_zero() {
                continue;
            }
            let abs = delta.abs();
            let mut inv_line = if *delta > Decimal::ZERO {
                JournalLine::debit(
                    acct.clone(),
                    abs,
                    func_ccy,
                    format!(
                        "Std cost write-up MR21 {} -> {} ({})",
                        cmd.part_id, cmd.new_standard_cost, cmd.reference
                    ),
                )
            } else {
                JournalLine::credit(
                    acct.clone(),
                    abs,
                    func_ccy,
                    format!(
                        "Std cost write-down MR21 {} -> {} ({})",
                        cmd.part_id, cmd.new_standard_cost, cmd.reference
                    ),
                )
            }
            .with_part(Some(cmd.part_id.clone()), None)
            .with_wbs(cmd.wbs_id.clone());
            inv_line.cost_center = cmd.cost_center.clone();
            je_lines.push(inv_line);
        }

        if !total_delta.is_zero() {
            let abs = total_delta.abs();
            let mut var_line = if total_delta > Decimal::ZERO {
                JournalLine::credit(
                    variance_account.clone(),
                    abs,
                    func_ccy,
                    format!("Std cost revaluation variance (favorable) {}", cmd.part_id),
                )
            } else {
                JournalLine::debit(
                    variance_account.clone(),
                    abs,
                    func_ccy,
                    format!("Std cost revaluation variance (unfavorable) {}", cmd.part_id),
                )
            }
            .with_part(Some(cmd.part_id.clone()), None)
            .with_wbs(cmd.wbs_id.clone());
            var_line.cost_center = cmd.cost_center.clone();
            je_lines.push(var_line);
        }

        let (journal_event_id, mut journal_entry) = if je_lines.is_empty() {
            (None, None)
        } else {
            let je_id = EventId::now();
            let voucher_id =
                next_sequential_journal_id(store, &[&ledger], &[], "JE", cmd.posting_date)?;
            let je = make_journal_entry(
                voucher_id,
                &cmd.company,
                cmd.posting_date,
                &cmd.reference,
                stock_event_id,
                &actor.id,
                je_lines,
            );
            je.validate_balanced()?;
            (Some(je_id), Some(je))
        };

        let (var_acct, var_amt, var_out) = if total_delta.is_zero() {
            (None, None, None)
        } else {
            (
                Some(variance_account.clone()),
                Some(-total_delta),
                Some((variance_account, Money::new(-total_delta, func_ccy))),
            )
        };

        let payload = StockEventPayload {
            movement_type: MovementType::StandardCostRevaluation,
            sap_code: "MR21".to_string(),
            part_id: cmd.part_id.clone(),
            posting_date: cmd.posting_date,
            reference: cmd.reference.clone(),
            base_unit,
            base_qty: Decimal::ZERO,
            tx_qty: Qty::new(Decimal::ZERO, base_unit),
            currency: func_ccy,
            valuation_method: new_method,
            inventory_class: inv_class,
            total_value: total_delta,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: None,
            dest_key: None,
            lot_id: None,
            serial_no: None,
            order_id: None,
            wbs_id: cmd.wbs_id.clone(),
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas,
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: Some(format!("MR21 standard cost -> {}", cmd.new_standard_cost)),
        };

        ensure_not_backdated_before_active_mr21(&ledger, &payload, cmd.posting_date)?;
        ensure_not_backdated_before_subsequent_movements(&ledger, &payload, cmd.posting_date)?;

        let mut stock_env = EventEnvelope::new(
            cmd.company.clone(),
            first_plant.clone(),
            actor.id.clone(),
            policy.writer_id.clone(),
            "stock",
            cmd.part_id.as_str(),
            "stock.revalued",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        stock_env.id = stock_event_id;

        let mut batch = vec![stock_env];
        if let (Some(je), Some(je_id)) = (&journal_entry, journal_event_id) {
            let mut je_env = EventEnvelope::new(
                cmd.company.clone(),
                first_plant,
                actor.id.clone(),
                policy.writer_id.clone(),
                "journal",
                je.id.clone(),
                "journal.posted",
                serde_json::to_value(je)?,
            )
            .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
            je_env.id = je_id;
            je_env.causation_id = Some(stock_event_id);
            batch.push(je_env);
        }

        let appended = append_with_unique_journal_ids(
            store,
            &mut batch,
            journal_entry.as_mut(),
            "JE",
            (cmd.part_id.as_str(), version),
        )?;
        let stock_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "stock")
            .cloned()
            .collect();
        let journal_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "journal")
            .cloned()
            .collect();

        Ok(PostMovementResult {
            stock_event_id,
            stock_events,
            journal_events,
            journal_entry,
            base_qty: Qty::new(total_qty, base_unit),
            total_value: Money::new(total_delta, func_ccy),
            variance: var_out,
        })
    }

    /// Posts an exact immutable reversal movement (`stock.reversed`) and paired reversing
    /// Universal Journal entry (`journal.reversed`) for a previously posted stock event.
    pub fn reverse_movement(
        store: &dyn EventStore,
        actor: &Actor,
        orig_event_id: EventId,
        reason: impl Into<String>,
        posting_date: NaiveDate,
    ) -> ErpResult<PostMovementResult> {
        let reason = reason.into();
        let orig_ev = store.get(orig_event_id)?.ok_or_else(|| {
            ErpError::NotFound(format!("stock event '{orig_event_id}' not found"))
        })?;

        if orig_ev.aggregate_type != "stock" {
            return Err(ErpError::Validation(format!(
                "event '{orig_event_id}' is aggregate '{}', expected 'stock'",
                orig_ev.aggregate_type
            )));
        }
        if orig_ev.event_type == "stock.reversed" {
            return Err(ErpError::Validation(format!(
                "cannot reverse reversal event '{orig_event_id}'"
            )));
        }

        let orig_payload: StockEventPayload = serde_json::from_value(orig_ev.payload.clone())?;

        // Collect the primary event and any paired intercompany event to reverse atomically.
        let version = Self::stock_version(store, orig_payload.part_id.as_str())?;
        let mut targets = vec![(orig_ev.clone(), orig_payload.clone())];
        if let Some(paired_id) = orig_payload.paired_event_id
            && let Some(paired_ev) = store.get(paired_id)?
        {
            let paired_payload: StockEventPayload =
                serde_json::from_value(paired_ev.payload.clone())?;
            targets.push((paired_ev, paired_payload));
        }

        // RBAC + state checks for every event in the atomic reversal group.
        let mut batch: Vec<EventEnvelope> = Vec::new();
        let mut primary_rev_id = EventId::now();
        let mut primary_rev_je: Option<JournalEntry> = None;
        let mut reserved_rev_je_ids: Vec<String> = Vec::new();

        for (idx, (ev, payload)) in targets.iter().enumerate() {
            Authorizer::check(actor, Permission::AdjustStock, &ev.company, ev.plant.as_ref())?;
            let mut touched_plants: BTreeSet<(CompanyCode, PlantId)> = BTreeSet::new();
            if let Some(sk) = &payload.source_key {
                touched_plants.insert((sk.company.clone(), sk.plant.clone()));
            }
            if let Some(dk) = &payload.dest_key {
                touched_plants.insert((dk.company.clone(), dk.plant.clone()));
            }
            for d in &payload.layer_deltas {
                touched_plants.insert((d.stock_key.company.clone(), d.stock_key.plant.clone()));
            }
            for r in &payload.reservation_deltas {
                touched_plants.insert((r.stock_key.company.clone(), r.stock_key.plant.clone()));
            }
            for (co, pl) in &touched_plants {
                Authorizer::check(actor, Permission::AdjustStock, co, Some(pl))?;
            }
            if posting_date < payload.posting_date {
                return Err(ErpError::Validation(format!(
                    "cannot backdate reversal of stock event '{}' to {} before original posting date {}",
                    ev.id, posting_date, payload.posting_date
                )));
            }
            ensure_period_writable_for_stock(store, actor, &ev.company, posting_date)?;
            let ledger = StockLedger::project(store, &ev.company)?;
            if ledger.is_event_reversed(ev.id) {
                return Err(ErpError::Validation(format!(
                    "stock event '{}' has already been reversed",
                    ev.id
                )));
            }

            let stock_seq_by_id: BTreeMap<EventId, u64> = store
                .query(&EventFilter {
                    company: Some(ev.company.clone()),
                    aggregate_type: Some("stock".to_string()),
                    ..Default::default()
                })?
                .into_iter()
                .filter_map(|e| e.seq.map(|s| (e.id, s)))
                .collect();
            let creation_history = ledger.stock_history_creation_order(&stock_seq_by_id);

            validate_reversal_feasibility(
                &ledger,
                &creation_history,
                ev.id,
                payload,
                posting_date,
            )?;

            let rev_stock_id = if idx == 0 {
                primary_rev_id
            } else {
                EventId::now()
            };
            let occurred_at = resolve_occurred_at(&ledger, posting_date, None);

            let mut prior_methods: BTreeMap<StockKey, ValuationMethod> = BTreeMap::new();
            if payload.movement_type == MovementType::StandardCostRevaluation {
                for (h_ev, h_payload) in &creation_history {
                    if h_ev.id == ev.id {
                        break;
                    }
                    for hd in &h_payload.layer_deltas {
                        prior_methods.insert(hd.stock_key.clone(), hd.valuation_method);
                    }
                }
            }

            let rev_layer_deltas: Vec<LayerDelta> = payload
                .layer_deltas
                .iter()
                .map(|d| {
                    let restored_method =
                        if payload.movement_type == MovementType::StandardCostRevaluation {
                            prior_methods
                                .get(&d.stock_key)
                                .copied()
                                .unwrap_or(d.valuation_method)
                        } else {
                            d.valuation_method
                        };
                    let restored_unit_cost =
                        if payload.movement_type == MovementType::StandardCostRevaluation {
                            match restored_method {
                                ValuationMethod::StandardCost { standard_unit_cost } => {
                                    standard_unit_cost
                                }
                                _ => d.unit_cost,
                            }
                        } else {
                            d.unit_cost
                        };
                    LayerDelta {
                        stock_key: d.stock_key.clone(),
                        layer_id: d.layer_id.clone(),
                        received_at: d.received_at,
                        source_event_id: d.source_event_id,
                        unit_cost: restored_unit_cost,
                        qty_delta: -d.qty_delta,
                        value_delta: -d.value_delta,
                        currency: d.currency,
                        base_unit: d.base_unit,
                        inventory_class: d.inventory_class,
                        valuation_method: restored_method,
                    }
                })
                .collect();

            let rev_res_deltas: Vec<ReservationDelta> = payload
                .reservation_deltas
                .iter()
                .map(|r| ReservationDelta {
                    stock_key: r.stock_key.clone(),
                    reserved_delta: -r.reserved_delta,
                    base_unit: r.base_unit,
                    currency: r.currency,
                    inventory_class: r.inventory_class,
                    valuation_method: r.valuation_method,
                })
                .collect();

            let mut rev_je_env: Option<EventEnvelope> = None;
            let mut rev_je_id_opt: Option<EventId> = None;

            if let Some(orig_je_event_id) = payload.journal_event_id {
                let prior_je_revs = store.query(&EventFilter {
                    company: Some(ev.company.clone()),
                    aggregate_type: Some("journal".to_string()),
                    event_type: Some("journal.reversed".to_string()),
                    ..Default::default()
                })?;
                if prior_je_revs
                    .iter()
                    .any(|r| r.reverses == Some(orig_je_event_id))
                {
                    return Err(ErpError::Validation(format!(
                        "paired journal event '{orig_je_event_id}' for stock event '{}' has already been reversed",
                        ev.id
                    )));
                }
                let orig_je_ev = store.get(orig_je_event_id)?.ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "paired journal event '{orig_je_event_id}' not found for reversal"
                    ))
                })?;
                let orig_je: JournalEntry = serde_json::from_value(orig_je_ev.payload.clone())?;
                let je_event_id = EventId::now();
                let rev_voucher_id = next_sequential_journal_id(
                    store,
                    &[&ledger],
                    &reserved_rev_je_ids,
                    "JE-REV",
                    posting_date,
                )?;
                reserved_rev_je_ids.push(rev_voucher_id.clone());
                let mut rev_je = orig_je.reversal(
                    rev_voucher_id,
                    posting_date,
                    actor.id.clone(),
                );
                rev_je.source_event_id = Some(rev_stock_id);
                rev_je.validate_balanced()?;

                let mut je_env = EventEnvelope::new(
                    ev.company.clone(),
                    ev.plant.clone(),
                    actor.id.clone(),
                    ev.writer_id.clone(),
                    "journal",
                    rev_je.id.clone(),
                    "journal.reversed",
                    serde_json::to_value(&rev_je)?,
                )
                .with_occurred_at(occurred_at + chrono::Duration::microseconds(1))
                .with_reverses(orig_je_event_id);
                je_env.id = je_event_id;
                je_env.causation_id = Some(rev_stock_id);
                je_env.correlation_id = ev.correlation_id.clone();

                if idx == 0 {
                    primary_rev_je = Some(rev_je);
                }
                rev_je_id_opt = Some(je_event_id);
                rev_je_env = Some(je_env);
            }

            let rev_valuation_method =
                if payload.movement_type == MovementType::StandardCostRevaluation {
                    rev_layer_deltas
                        .first()
                        .map(|d| d.valuation_method)
                        .unwrap_or(payload.valuation_method)
                } else {
                    payload.valuation_method
                };

            let rev_payload = StockEventPayload {
                movement_type: MovementType::Reversal,
                sap_code: MovementType::Reversal.sap_code().to_string(),
                part_id: payload.part_id.clone(),
                posting_date,
                reference: format!("REV:{}", payload.reference),
                base_unit: payload.base_unit,
                base_qty: -payload.base_qty,
                tx_qty: Qty::new(-payload.tx_qty.value, payload.tx_qty.unit),
                currency: payload.currency,
                valuation_method: rev_valuation_method,
                inventory_class: payload.inventory_class,
                total_value: -payload.total_value,
                variance_account: payload.variance_account.clone(),
                variance_amount: payload.variance_amount.map(|v| -v),
                source_key: payload.dest_key.clone(),
                dest_key: payload.source_key.clone(),
                lot_id: payload.lot_id.clone(),
                serial_no: payload.serial_no.clone(),
                order_id: payload.order_id.clone(),
                wbs_id: payload.wbs_id.clone(),
                partner_company: payload.partner_company.clone(),
                wip_delta: -payload.wip_delta,
                layer_deltas: rev_layer_deltas,
                reservation_deltas: rev_res_deltas,
                journal_event_id: rev_je_id_opt,
                paired_event_id: None,
                reason: Some(reason.clone()),
            };

            let mut rev_stock_env = EventEnvelope::new(
                ev.company.clone(),
                ev.plant.clone(),
                actor.id.clone(),
                ev.writer_id.clone(),
                "stock",
                payload.part_id.as_str(),
                "stock.reversed",
                serde_json::to_value(&rev_payload)?,
            )
            .with_occurred_at(occurred_at)
            .with_reverses(ev.id);
            rev_stock_env.id = rev_stock_id;
            rev_stock_env.correlation_id = ev.correlation_id.clone();

            if idx == 0 {
                primary_rev_id = rev_stock_id;
            }
            batch.push(rev_stock_env);
            if let Some(je_env) = rev_je_env {
                batch.push(je_env);
            }
        }

        let appended = append_with_unique_journal_ids(
            store,
            &mut batch,
            primary_rev_je.as_mut(),
            "JE-REV",
            (orig_payload.part_id.as_str(), version),
        )?;
        let stock_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "stock")
            .cloned()
            .collect();
        let journal_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "journal")
            .cloned()
            .collect();

        Ok(PostMovementResult {
            stock_event_id: primary_rev_id,
            stock_events,
            journal_events,
            journal_entry: primary_rev_je,
            base_qty: Qty::new(-orig_payload.base_qty, orig_payload.base_unit),
            total_value: Money::new(-orig_payload.total_value, orig_payload.currency),
            variance: orig_payload.variance_account.zip(
                orig_payload
                    .variance_amount
                    .map(|v| Money::new(-v, orig_payload.currency)),
            ),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_goods_receipt_po(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "GoodsReceiptPo cannot receive directly into {:?} bucket",
                m.bucket
            )));
        }
        if let StockBucket::SalesOrderEStock { sales_order_id } = &m.bucket
            && sales_order_id.trim().is_empty()
        {
            return Err(ErpError::Validation(
                "GoodsReceiptPo into SalesOrderEStock requires a non-empty sales_order_id".into(),
            ));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        if let StockBucket::VendorConsignmentKStock { vendor_id } = &m.bucket {
            if vendor_id.trim().is_empty() {
                return Err(ErpError::Validation(
                    "GoodsReceiptPo into VendorConsignmentKStock requires a non-empty vendor_id"
                        .into(),
                ));
            }
            if m.unit_cost.is_some_and(|c| !c.is_zero()) {
                return Err(ErpError::Validation(
                    "GoodsReceiptPo into VendorConsignmentKStock must be zero-cost ($0.00 GL value until 411 K withdrawal)"
                        .into(),
                ));
            }
            let dest_key = StockKey::new(
                m.company.clone(),
                m.plant.clone(),
                m.storage_location.clone(),
                m.part_id.clone(),
                m.bucket.clone(),
                m.lot_id.clone(),
                m.serial_no.clone(),
            );
            ensure_serial_not_on_hand(ledger, &dest_key)?;
            let dest_class = ledger
                .position(&dest_key)
                .filter(|p| p.on_hand > Decimal::ZERO)
                .map(|p| p.inventory_class)
                .unwrap_or(part_cfg.inventory_class);
            let layer_id = layer_id_for_receipt(part_cfg.valuation_method, &dest_key, stock_event_id);
            let layer_delta = LayerDelta {
                stock_key: dest_key.clone(),
                layer_id,
                received_at: occurred_at,
                source_event_id: stock_event_id,
                unit_cost: Decimal::ZERO,
                qty_delta: base_qty.value,
                value_delta: Decimal::ZERO,
                currency: func_ccy,
                base_unit: part_cfg.base_unit,
                inventory_class: dest_class,
                valuation_method: part_cfg.valuation_method,
            };
            let payload = StockEventPayload {
                movement_type: MovementType::GoodsReceiptPo,
                sap_code: "101-K".to_string(),
                part_id: m.part_id.clone(),
                posting_date: m.posting_date,
                reference: m.reference.clone(),
                base_unit: part_cfg.base_unit,
                base_qty: base_qty.value,
                tx_qty: m.qty,
                currency: func_ccy,
                valuation_method: part_cfg.valuation_method,
                inventory_class: dest_class,
                total_value: Decimal::ZERO,
                variance_account: None,
                variance_amount: None,
                source_key: None,
                dest_key: Some(dest_key),
                lot_id: m.lot_id.clone(),
                serial_no: m.serial_no.clone(),
                order_id: m.order_id.clone(),
                wbs_id: None,
                partner_company: m.partner_company.clone(),
                wip_delta: Decimal::ZERO,
                layer_deltas: vec![layer_delta],
                reservation_deltas: vec![],
                journal_event_id: None,
                paired_event_id: None,
                reason: m.reason.clone(),
            };
            return Ok((payload, None, None));
        }

        let unit_cost = m.unit_cost.ok_or_else(|| {
            ErpError::Validation("GoodsReceiptPo requires unit_cost".into())
        })?;

        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        ensure_serial_not_on_hand(ledger, &dest_key)?;

        let mut rv = compute_receipt_valuation(
            &dest_key,
            part_cfg,
            base_qty.value,
            m.qty.value,
            unit_cost,
            tx_ccy,
            func_ccy,
            fx_rate,
            occurred_at,
            stock_event_id,
        )?;
        let dest_class = ledger
            .position(&dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class)
            .unwrap_or(part_cfg.inventory_class);
        rv.layer_delta.inventory_class = dest_class;

        let inv_acct = dest_key.bucket.inventory_account(dest_class);
        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());

        let lines = build_receipt_journal_lines(
            &inv_acct,
            AccountCode::from(accounts::GR_IR_CLEARING),
            AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE),
            &rv,
            tx_ccy,
            func_ccy,
            part_cfg.valuation_method,
            &eff_wbs,
            m.cost_center.as_ref(),
            m.partner_company.as_ref(),
            &m.part_id,
            m.lot_id.as_ref(),
            &format!("PO GR 101 {}", m.reference),
            "GR/IR clearing",
            "Purchase price variance",
        );

        let (var_acct, var_amt, var_out) = variance_fields(
            accounts::PURCHASE_PRICE_VARIANCE,
            rv.variance_func,
            func_ccy,
        );

        let payload = StockEventPayload {
            movement_type: MovementType::GoodsReceiptPo,
            sap_code: "101".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dest_class,
            total_value: rv.inv_value_func,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: None,
            dest_key: Some(dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![rv.layer_delta],
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_goods_issue(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        _occurred_at: DateTime<Utc>,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        let internal = m.movement_type == MovementType::InternalUse;
        let order_id = m.order_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if internal {
            if order_id.is_some() || m.planned_qty.is_some() || m.reference.trim().is_empty() {
                return Err(ErpError::Validation("For internal use, give a recipient or purpose without a work order.".into()));
            }
        } else if order_id.is_none() {
            return Err(ErpError::Validation("Choose a work order, or issue supplies for internal use.".into()));
        }
        if !m.bucket.can_issue_or_deliver() {
            return Err(ErpError::Validation(format!(
                "cannot issue stock from {:?} bucket",
                m.bucket
            )));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dep = deplete_stock(
            ledger,
            &source_key,
            part_cfg,
            base_qty.value,
            func_ccy,
            m.consume_reservation,
            m.qty.unit != part_cfg.base_unit,
        )?;

        let dp = func_ccy.minor_units();
        let active_method = ledger
            .position(&source_key)
            .map(|p| p.valuation_method)
            .unwrap_or(part_cfg.valuation_method);
        let (issue_value, usage_var) = if let Some(planned) = m.planned_qty {
            let planned_base = part_cfg.to_base_qty(planned)?;
            if planned_base.value < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "planned_qty cannot be negative".into(),
                ));
            }
            let wip_v = match active_method {
                ValuationMethod::StandardCost { standard_unit_cost } => round_money(
                    checked_mul_dec(
                        planned_base.value,
                        standard_unit_cost,
                        "GoodsIssueToOrder planned standard cost",
                    )?,
                    dp,
                ),
                _ => {
                    let numer = checked_mul_dec(
                        dep.total_value,
                        planned_base.value,
                        "GoodsIssueToOrder planned valuation numerator",
                    )?;
                    let ratio = checked_div_dec(
                        numer,
                        dep.depleted_qty,
                        "GoodsIssueToOrder planned valuation ratio",
                    )?;
                    round_money(ratio, dp)
                }
            };
            let usage_v = checked_sub_dec(
                dep.total_value,
                wip_v,
                "GoodsIssueToOrder usage variance",
            )?;
            (wip_v, usage_v)
        } else {
            (dep.total_value, Decimal::ZERO)
        };

        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());
        let order_id = order_id.unwrap_or(&m.reference);
        let code = m.movement_type.sap_code();

        let mut lines = Vec::new();
        if !issue_value.is_zero() || (usage_var.is_zero() && dep.total_value.is_zero()) {
            let (account, memo) = if internal {
                (accounts::OFFICE_SHOP_SUPPLIES, format!("Internal use {order_id}"))
            } else {
                (accounts::INVENTORY_WIP, format!("WO issue {code} {order_id}"))
            };
            let mut line = JournalLine::debit(account, issue_value, func_ccy, memo)
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            if internal {
                line.cost_center = m.cost_center.clone();
            }
            lines.push(line);
        }
        if usage_var > Decimal::ZERO {
            let mut l = JournalLine::debit(
                accounts::MFG_USAGE_VARIANCE,
                usage_var,
                func_ccy,
                format!("Mfg usage variance {order_id}"),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            l.cost_center = m.cost_center.clone();
            lines.push(l);
        } else if usage_var < Decimal::ZERO {
            let mut l = JournalLine::credit(
                accounts::MFG_USAGE_VARIANCE,
                -usage_var,
                func_ccy,
                format!("Mfg usage variance (favorable) {order_id}"),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            l.cost_center = m.cost_center.clone();
            lines.push(l);
        }
        let mut emitted_inv_credit = false;
        for (acct, amt) in &dep.credit_by_account {
            if !amt.is_zero() {
                lines.push(
                    JournalLine::credit(
                        acct.clone(),
                        *amt,
                        func_ccy,
                        format!("Inventory issue {code} {order_id}"),
                    )
                    .with_wbs(eff_wbs.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
                emitted_inv_credit = true;
            }
        }
        if !emitted_inv_credit && lines.len() == 1 {
            let src_inv_acct = source_key.bucket.inventory_account(dep.inventory_class);
            lines.push(
                JournalLine::credit(
                    src_inv_acct,
                    Decimal::ZERO,
                    func_ccy,
                    format!("Inventory issue {code} {order_id}"),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
        }

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::MFG_USAGE_VARIANCE, usage_var, func_ccy);

        let payload = StockEventPayload {
            movement_type: m.movement_type,
            sap_code: code.to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: dep.depleted_qty,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dep.inventory_class,
            total_value: dep.total_value,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: Some(source_key),
            dest_key: None,
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: if internal { Decimal::ZERO } else { issue_value },
            layer_deltas: dep.layer_deltas,
            reservation_deltas: dep.reservation_deltas,
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_goods_receipt_from_order(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "GoodsReceiptFromOrder cannot receive directly into {:?} bucket",
                m.bucket
            )));
        }
        if let StockBucket::SalesOrderEStock { sales_order_id } = &m.bucket
            && sales_order_id.trim().is_empty()
        {
            return Err(ErpError::Validation(
                "GoodsReceiptFromOrder into SalesOrderEStock requires a non-empty sales_order_id"
                    .into(),
            ));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        ensure_serial_not_on_hand(ledger, &dest_key)?;

        let (mut rv, effective_tx_ccy) = match (m.unit_cost, part_cfg.valuation_method) {
            (Some(c), _) => (
                compute_receipt_valuation(
                    &dest_key,
                    part_cfg,
                    base_qty.value,
                    m.qty.value,
                    c,
                    tx_ccy,
                    func_ccy,
                    fx_rate,
                    occurred_at,
                    stock_event_id,
                )?,
                tx_ccy,
            ),
            (None, ValuationMethod::StandardCost { standard_unit_cost }) => {
                // Standard unit cost is denominated in functional currency; compute directly
                // in func_ccy so a foreign movement currency never multiplies it by fx_rate.
                let actual_func = round_money(
                    checked_mul_dec(
                        base_qty.value,
                        standard_unit_cost,
                        "GoodsReceiptFromOrder standard cost valuation",
                    )?,
                    func_ccy.minor_units(),
                );
                let rv = compute_receipt_valuation_from_total(
                    &dest_key,
                    part_cfg,
                    base_qty.value,
                    actual_func,
                    standard_unit_cost,
                    func_ccy,
                    occurred_at,
                    stock_event_id,
                )?;
                (rv, func_ccy)
            }
            (None, _) => {
                return Err(ErpError::Validation(
                    "GoodsReceiptFromOrder requires unit_cost for FIFO/MovingAverage parts".into(),
                ));
            }
        };

        let dest_class = ledger
            .position(&dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class)
            .unwrap_or(part_cfg.inventory_class);
        rv.layer_delta.inventory_class = dest_class;

        let inv_acct = dest_key.bucket.inventory_account(dest_class);
        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());
        let order_id = m.order_id.clone().unwrap_or_else(|| m.reference.clone());

        let lines = build_receipt_journal_lines(
            &inv_acct,
            AccountCode::from(accounts::INVENTORY_WIP),
            AccountCode::from(accounts::MFG_USAGE_VARIANCE),
            &rv,
            effective_tx_ccy,
            func_ccy,
            part_cfg.valuation_method,
            &eff_wbs,
            m.cost_center.as_ref(),
            m.partner_company.as_ref(),
            &m.part_id,
            m.lot_id.as_ref(),
            &format!("WO receipt 101-WO {order_id}"),
            &format!("WIP absorption {order_id}"),
            &format!("Mfg usage variance {order_id}"),
        );

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::MFG_USAGE_VARIANCE, rv.variance_func, func_ccy);

        let payload = StockEventPayload {
            movement_type: MovementType::GoodsReceiptFromOrder,
            sap_code: "101-WO".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dest_class,
            total_value: rv.inv_value_func,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: None,
            dest_key: Some(dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: Some(order_id),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: -rv.actual_value_func,
            layer_deltas: vec![rv.layer_delta],
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    /// SAP `531` — By-product / co-product receipt from a production order (e.g. machining swarf
    /// recovery, secondary co-product yield). Debits destination inventory (`1300`/`1320`/`1330`)
    /// and credits `1310` WIP (production cost credit), posting `5110` variance if standard-costed.
    #[allow(clippy::too_many_arguments)]
    fn build_by_product_receipt_531(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "ByProductReceipt531 cannot receive directly into {:?} bucket",
                m.bucket
            )));
        }
        if let StockBucket::SalesOrderEStock { sales_order_id } = &m.bucket
            && sales_order_id.trim().is_empty()
        {
            return Err(ErpError::Validation(
                "ByProductReceipt531 into SalesOrderEStock requires a non-empty sales_order_id"
                    .into(),
            ));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        ensure_serial_not_on_hand(ledger, &dest_key)?;

        let (mut rv, effective_tx_ccy) = match (m.unit_cost, part_cfg.valuation_method) {
            (Some(c), _) => (
                compute_receipt_valuation(
                    &dest_key,
                    part_cfg,
                    base_qty.value,
                    m.qty.value,
                    c,
                    tx_ccy,
                    func_ccy,
                    fx_rate,
                    occurred_at,
                    stock_event_id,
                )?,
                tx_ccy,
            ),
            (None, ValuationMethod::StandardCost { standard_unit_cost }) => {
                let actual_func = round_money(
                    checked_mul_dec(
                        base_qty.value,
                        standard_unit_cost,
                        "ByProductReceipt531 standard cost valuation",
                    )?,
                    func_ccy.minor_units(),
                );
                let rv = compute_receipt_valuation_from_total(
                    &dest_key,
                    part_cfg,
                    base_qty.value,
                    actual_func,
                    standard_unit_cost,
                    func_ccy,
                    occurred_at,
                    stock_event_id,
                )?;
                (rv, func_ccy)
            }
            (None, _) => {
                return Err(ErpError::Validation(
                    "ByProductReceipt531 requires unit_cost for FIFO/MovingAverage parts".into(),
                ));
            }
        };

        let dest_class = ledger
            .position(&dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class)
            .unwrap_or(part_cfg.inventory_class);
        rv.layer_delta.inventory_class = dest_class;

        let inv_acct = dest_key.bucket.inventory_account(dest_class);
        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());
        let order_id = m.order_id.clone().unwrap_or_else(|| m.reference.clone());

        let lines = build_receipt_journal_lines(
            &inv_acct,
            AccountCode::from(accounts::INVENTORY_WIP),
            AccountCode::from(accounts::MFG_USAGE_VARIANCE),
            &rv,
            effective_tx_ccy,
            func_ccy,
            part_cfg.valuation_method,
            &eff_wbs,
            m.cost_center.as_ref(),
            m.partner_company.as_ref(),
            &m.part_id,
            m.lot_id.as_ref(),
            &format!("By-product receipt 531 {order_id}"),
            &format!("WIP by-product credit 531 {order_id}"),
            &format!("By-product valuation variance 531 {order_id}"),
        );

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::MFG_USAGE_VARIANCE, rv.variance_func, func_ccy);

        let payload = StockEventPayload {
            movement_type: MovementType::ByProductReceipt531,
            sap_code: "531".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dest_class,
            total_value: rv.inv_value_func,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: None,
            dest_key: Some(dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: Some(order_id),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: -rv.actual_value_func,
            layer_deltas: vec![rv.layer_delta],
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_storage_transfer(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if let Some(dp) = &m.dest_plant
            && dp != &m.plant
        {
            return Err(ErpError::Validation(
                "StorageTransfer (311) must be within the same plant; use PlantTransfer (301)"
                    .into(),
            ));
        }
        let dest_bucket = m.dest_bucket.clone().unwrap_or_else(|| m.bucket.clone());
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) || matches!(
            dest_bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(
                "StorageTransfer cannot move to/from special stock buckets (InTransit, AtSubcontractor, SalesOrderEStock, VendorConsignmentKStock, CustomerReturns)".into(),
            ));
        }

        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            dest_loc,
            m.part_id.clone(),
            dest_bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        if source_key == dest_key {
            return Err(ErpError::Validation(
                "StorageTransfer source and destination StockKey are identical".into(),
            ));
        }

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::StorageTransfer,
            "311",
            source_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_plant_transfer(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        let dest_plant = m.dest_plant.clone().ok_or_else(|| {
            ErpError::Validation("PlantTransfer (301) requires dest_plant".into())
        })?;
        if dest_plant == m.plant {
            return Err(ErpError::Validation(
                "PlantTransfer (301) requires dest_plant != plant".into(),
            ));
        }
        if !m.bucket.can_issue_or_deliver() {
            return Err(ErpError::Validation(format!(
                "PlantTransfer (301) cannot ship from {:?} bucket",
                m.bucket
            )));
        }
        let dest_bucket = m.dest_bucket.clone().unwrap_or_else(|| m.bucket.clone());
        if matches!(
            dest_bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "PlantTransfer (301) cannot target {:?} bucket",
                dest_bucket
            )));
        }

        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            dest_plant,
            dest_loc,
            m.part_id.clone(),
            dest_bucket,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::PlantTransfer,
            "301",
            source_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_sto_ship(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if !m.bucket.can_issue_or_deliver() {
            return Err(ErpError::Validation(format!(
                "StoShip (641) cannot ship from {:?} bucket",
                m.bucket
            )));
        }
        let dest_plant = m.dest_plant.clone().ok_or_else(|| {
            ErpError::Validation("StoShip (641) requires dest_plant".into())
        })?;
        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());

        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let in_transit_key = StockKey::new(
            m.company.clone(),
            dest_plant,
            dest_loc,
            m.part_id.clone(),
            StockBucket::InTransit,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::StoShip,
            "641",
            source_key,
            in_transit_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_intracompany_sto_receive(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        let src_plant = m.source_plant.clone().unwrap_or_else(|| m.plant.clone());
        let src_loc = m
            .source_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let dest_bucket = m.dest_bucket.clone().unwrap_or(StockBucket::Unrestricted);
        if matches!(
            dest_bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "StoReceive (101-STO) destination bucket cannot be {:?}",
                dest_bucket
            )));
        }

        let in_transit_key = StockKey::new(
            m.company.clone(),
            src_plant,
            src_loc,
            m.part_id.clone(),
            StockBucket::InTransit,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            dest_bucket,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::StoReceive,
            "101-STO",
            in_transit_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    /// Intercompany STO receipt (`101-STO` across legal entities): atomically clears sender's
    /// `InTransit` (`1390` -> `5055` IC Seller COGS & `1250` IC AR / `4050` IC Rev) and receives into
    /// receiver's inventory (`1300`/`1320`/`1330`/`1340` + optional `5100` PPV -> `2300` IC AP).
    #[allow(clippy::too_many_arguments)]
    fn post_intercompany_sto_receive(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        recv_ledger: &StockLedger,
        recv_part_cfg: &PartValuationConfig,
        m: MovementRequest,
        base_qty: Qty,
        recv_occurred_at: DateTime<Utc>,
        stock: (&str, u64),
    ) -> ErpResult<PostMovementResult> {
        let sender_co = m.partner_company.clone().ok_or_else(|| {
            ErpError::Validation("intercompany StoReceive requires partner_company".into())
        })?;
        let sender_ledger = StockLedger::project(store, &sender_co)?;
        let (mut batch, recv_stock_id, mut recv_je, inv_value, var_out) =
            Self::prepare_intercompany_sto_receive_on_ledgers(
                store,
                actor,
                policy,
                &sender_ledger,
                recv_ledger,
                recv_part_cfg,
                m,
                base_qty,
                recv_occurred_at,
                &[],
            )?;

        let appended = append_with_unique_journal_ids(
            store,
            &mut batch,
            Some(&mut recv_je),
            "JE",
            stock,
        )?;
        let stock_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "stock")
            .cloned()
            .collect();
        let journal_events = appended
            .iter()
            .filter(|e| e.aggregate_type == "journal")
            .cloned()
            .collect();

        Ok(PostMovementResult {
            stock_event_id: recv_stock_id,
            stock_events,
            journal_events,
            journal_entry: Some(recv_je),
            base_qty,
            total_value: inv_value,
            variance: var_out,
        })
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn prepare_intercompany_sto_receive_on_ledgers(
        store: &dyn EventStore,
        actor: &Actor,
        policy: &LedgerPolicy,
        sender_ledger: &StockLedger,
        recv_ledger: &StockLedger,
        recv_part_cfg: &PartValuationConfig,
        m: MovementRequest,
        base_qty: Qty,
        recv_occurred_at: DateTime<Utc>,
        reserved_je_ids: &[String],
    ) -> ErpResult<(
        Vec<EventEnvelope>,
        EventId,
        JournalEntry,
        Money,
        Option<(AccountCode, Money)>,
    )> {
        let sender_co = m.partner_company.clone().ok_or_else(|| {
            ErpError::Validation("intercompany StoReceive requires partner_company".into())
        })?;
        ensure_period_writable_for_stock(store, actor, &m.company, m.posting_date)?;
        ensure_period_writable_for_stock(store, actor, &sender_co, m.posting_date)?;
        let sender_part_cfg = policy.part_config(&sender_co, &m.part_id);
        ensure_valuation_method_compatible(
            sender_ledger,
            &m.part_id,
            sender_part_cfg.valuation_method,
            false,
        )?;
        let sender_base_qty = sender_part_cfg.to_base_qty(m.qty)?;
        if sender_base_qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "intercompany StoReceive sender quantity must be positive, got {}",
                sender_base_qty
            )));
        }
        if m.serial_no.is_some() && sender_base_qty.value.abs() != Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "serialized intercompany StoReceive must have sender base quantity of 1, got {}",
                sender_base_qty
            )));
        }
        let sender_ccy = policy.functional_currency(&sender_co);
        let recv_ccy = policy.functional_currency(&m.company);

        let src_plant = m.source_plant.clone().unwrap_or_else(|| m.plant.clone());
        let src_loc = m
            .source_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let sender_transit_key = StockKey::new(
            sender_co.clone(),
            src_plant,
            src_loc,
            m.part_id.clone(),
            StockBucket::InTransit,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        let dest_bucket = m.dest_bucket.clone().unwrap_or(StockBucket::Unrestricted);
        if matches!(
            dest_bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "StoReceive destination bucket cannot be {:?}",
                dest_bucket
            )));
        }
        validate_q_stock_wbs(&dest_bucket, m.wbs_id.as_ref())?;

        let recv_dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            dest_bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        ensure_serial_not_on_hand(recv_ledger, &recv_dest_key)?;

        // Deplete sender's InTransit stock using sender's base-unit conversion (not receiver's).
        let sender_dep = deplete_stock(
            sender_ledger,
            &sender_transit_key,
            &sender_part_cfg,
            sender_base_qty.value,
            sender_ccy,
            false,
            m.qty.unit != sender_part_cfg.base_unit,
        )?;
        let sender_cost_val = sender_dep.total_value;

        // Compute transfer price in both receiver and sender functional currencies
        let (transfer_recv, transfer_sender) = if let Some(uc) = m.unit_cost {
            let tx_ccy = m.currency.unwrap_or(recv_ccy);
            let tx_total = round_money(
                checked_mul_dec(m.qty.value, uc, "intercompany STO transfer total")?,
                tx_ccy.minor_units(),
            );
            let r_rate = resolve_fx_rate(policy, tx_ccy, recv_ccy, m.posting_date, m.fx_rate)?;
            let t_recv = if tx_ccy == recv_ccy {
                tx_total
            } else {
                round_money(
                    checked_mul_dec(tx_total, r_rate, "intercompany STO receiver FX conversion")?,
                    recv_ccy.minor_units(),
                )
            };
            let s_rate = resolve_fx_rate(policy, tx_ccy, sender_ccy, m.posting_date, None)?;
            let t_send = if tx_ccy == sender_ccy {
                tx_total
            } else {
                round_money(
                    checked_mul_dec(tx_total, s_rate, "intercompany STO sender FX conversion")?,
                    sender_ccy.minor_units(),
                )
            };
            (t_recv, t_send)
        } else {
            // Transfer at sender's cost
            let rate = resolve_fx_rate(policy, sender_ccy, recv_ccy, m.posting_date, m.fx_rate)?;
            let t_recv = if sender_ccy == recv_ccy {
                sender_cost_val
            } else {
                round_money(
                    checked_mul_dec(
                        sender_cost_val,
                        rate,
                        "intercompany STO sender-cost FX conversion",
                    )?,
                    recv_ccy.minor_units(),
                )
            };
            (t_recv, sender_cost_val)
        };

        let sender_stock_id = EventId::now();
        let sender_je_id = EventId::now();
        let recv_stock_id = EventId::now();
        let recv_je_id = EventId::now();
        let corr_id = m
            .correlation_id
            .clone()
            .unwrap_or_else(|| format!("IC-STO-{recv_stock_id}"));
        let sender_occurred_at = resolve_occurred_at(sender_ledger, m.posting_date, m.occurred_at);

        // Build receiver layer & valuation
        let recv_unit_cost_tx = if !m.qty.value.is_zero() {
            checked_div_dec(
                transfer_recv,
                m.qty.value,
                "intercompany STO receiver unit cost",
            )?
        } else {
            Decimal::ZERO
        };
        let mut rv = compute_receipt_valuation_from_total(
            &recv_dest_key,
            recv_part_cfg,
            base_qty.value,
            transfer_recv,
            recv_unit_cost_tx,
            recv_ccy,
            recv_occurred_at,
            recv_stock_id,
        )?;
        let recv_dest_class = recv_ledger
            .position(&recv_dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class)
            .unwrap_or(recv_part_cfg.inventory_class);
        rv.layer_delta.inventory_class = recv_dest_class;

        let recv_inv_acct = recv_dest_key.bucket.inventory_account(recv_dest_class);
        let eff_wbs = effective_wbs(&dest_bucket, None, m.wbs_id.as_ref());

        // Receiver JE (in recv_ccy): Dr Inv / Dr/Cr 5100 PPV / Cr 2300 IC Payable
        let recv_lines = build_receipt_journal_lines(
            &recv_inv_acct,
            AccountCode::from(accounts::INTERCOMPANY_PAYABLE),
            AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE),
            &rv,
            recv_ccy,
            recv_ccy,
            recv_part_cfg.valuation_method,
            &eff_wbs,
            m.cost_center.as_ref(),
            Some(&sender_co),
            &m.part_id,
            m.lot_id.as_ref(),
            &format!("IC STO receipt 101-STO {}", m.reference),
            &format!("IC payable to {sender_co} {}", m.reference),
            "IC STO purchase price variance",
        );
        let mut local_reserved = reserved_je_ids.to_vec();
        let recv_voucher_id = next_sequential_journal_id(
            store,
            &[sender_ledger, recv_ledger],
            &local_reserved,
            "JE",
            m.posting_date,
        )?;
        local_reserved.push(recv_voucher_id.clone());
        let recv_je = make_journal_entry(
            recv_voucher_id,
            &m.company,
            m.posting_date,
            &m.reference,
            recv_stock_id,
            &actor.id,
            recv_lines,
        );
        recv_je.validate_balanced()?;

        // Sender JE (in sender_ccy): Dr 5055 IC Seller COGS / Cr 1390 In-Transit + Dr 1250 IC AR / Cr 4050 IC Rev
        let mut sender_lines = Vec::new();
        sender_lines.push(
            JournalLine::debit(
                accounts::INTERCOMPANY_SELLER_COGS,
                sender_cost_val,
                sender_ccy,
                format!("IC STO seller COGS {}", m.reference),
            )
            .with_partner(Some(m.company.clone()))
            .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
        );
        sender_lines.push(
            JournalLine::credit(
                accounts::INTERCOMPANY_IN_TRANSIT,
                sender_cost_val,
                sender_ccy,
                format!("Clear IC in-transit {}", m.reference),
            )
            .with_partner(Some(m.company.clone()))
            .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
        );
        if !transfer_sender.is_zero() {
            sender_lines.push(
                JournalLine::debit(
                    accounts::INTERCOMPANY_RECEIVABLE,
                    transfer_sender,
                    sender_ccy,
                    format!("IC receivable from {} {}", m.company, m.reference),
                )
                .with_partner(Some(m.company.clone()))
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
            sender_lines.push(
                JournalLine::credit(
                    accounts::INTERCOMPANY_REVENUE,
                    transfer_sender,
                    sender_ccy,
                    format!("IC revenue {}", m.reference),
                )
                .with_partner(Some(m.company.clone()))
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
        }
        let sender_voucher_id = next_sequential_journal_id(
            store,
            &[sender_ledger, recv_ledger],
            &local_reserved,
            "JE",
            m.posting_date,
        )?;
        let sender_je = make_journal_entry(
            sender_voucher_id,
            &sender_co,
            m.posting_date,
            &m.reference,
            sender_stock_id,
            &actor.id,
            sender_lines,
        );
        sender_je.validate_balanced()?;

        let sender_payload = StockEventPayload {
            movement_type: MovementType::StoReceive,
            sap_code: "101-STO".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: sender_part_cfg.base_unit,
            base_qty: sender_dep.depleted_qty,
            tx_qty: m.qty,
            currency: sender_ccy,
            valuation_method: sender_part_cfg.valuation_method,
            inventory_class: sender_part_cfg.inventory_class,
            total_value: sender_cost_val,
            variance_account: None,
            variance_amount: None,
            source_key: Some(sender_transit_key.clone()),
            dest_key: Some(recv_dest_key.clone()),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: None,
            partner_company: Some(m.company.clone()),
            wip_delta: Decimal::ZERO,
            layer_deltas: sender_dep.layer_deltas,
            reservation_deltas: vec![],
            journal_event_id: Some(sender_je_id),
            paired_event_id: Some(recv_stock_id),
            reason: m.reason.clone(),
        };

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::PURCHASE_PRICE_VARIANCE, rv.variance_func, recv_ccy);

        let recv_payload = StockEventPayload {
            movement_type: MovementType::StoReceive,
            sap_code: "101-STO".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: recv_part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: recv_ccy,
            valuation_method: recv_part_cfg.valuation_method,
            inventory_class: recv_dest_class,
            total_value: rv.inv_value_func,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: Some(sender_transit_key),
            dest_key: Some(recv_dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: Some(sender_co.clone()),
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![rv.layer_delta],
            reservation_deltas: vec![],
            journal_event_id: Some(recv_je_id),
            paired_event_id: Some(sender_stock_id),
            reason: m.reason.clone(),
        };

        ensure_not_backdated_before_active_mr21(sender_ledger, &sender_payload, m.posting_date)?;
        ensure_not_backdated_before_active_mr21(recv_ledger, &recv_payload, m.posting_date)?;
        ensure_not_backdated_before_subsequent_movements(
            sender_ledger,
            &sender_payload,
            m.posting_date,
        )?;
        ensure_not_backdated_before_subsequent_movements(
            recv_ledger,
            &recv_payload,
            m.posting_date,
        )?;

        let mut sender_stock_env = EventEnvelope::new(
            sender_co.clone(),
            None,
            actor.id.clone(),
            policy.writer_id.clone(),
            "stock",
            m.part_id.as_str(),
            "stock.sto_received",
            serde_json::to_value(&sender_payload)?,
        )
        .with_occurred_at(sender_occurred_at)
        .with_correlation(corr_id.clone());
        sender_stock_env.id = sender_stock_id;
        sender_stock_env.git_commit = m.git_commit.clone();

        let mut sender_je_env = EventEnvelope::new(
            sender_co,
            None,
            actor.id.clone(),
            policy.writer_id.clone(),
            "journal",
            sender_je.id.clone(),
            "journal.posted",
            serde_json::to_value(&sender_je)?,
        )
        .with_occurred_at(sender_occurred_at + chrono::Duration::microseconds(1))
        .with_correlation(corr_id.clone());
        sender_je_env.id = sender_je_id;
        sender_je_env.causation_id = Some(sender_stock_id);
        sender_je_env.git_commit = m.git_commit.clone();

        let mut recv_stock_env = EventEnvelope::new(
            m.company.clone(),
            Some(m.plant.clone()),
            actor.id.clone(),
            policy.writer_id.clone(),
            "stock",
            m.part_id.as_str(),
            "stock.sto_received",
            serde_json::to_value(&recv_payload)?,
        )
        .with_occurred_at(recv_occurred_at)
        .with_correlation(corr_id.clone());
        recv_stock_env.id = recv_stock_id;
        recv_stock_env.git_commit = m.git_commit.clone();

        let mut recv_je_env = EventEnvelope::new(
            m.company.clone(),
            Some(m.plant.clone()),
            actor.id.clone(),
            policy.writer_id.clone(),
            "journal",
            recv_je.id.clone(),
            "journal.posted",
            serde_json::to_value(&recv_je)?,
        )
        .with_occurred_at(recv_occurred_at + chrono::Duration::microseconds(1))
        .with_correlation(corr_id);
        recv_je_env.id = recv_je_id;
        recv_je_env.causation_id = Some(recv_stock_id);
        recv_je_env.git_commit = m.git_commit.clone();

        Ok((
            vec![
                sender_stock_env,
                sender_je_env,
                recv_stock_env,
                recv_je_env,
            ],
            recv_stock_id,
            recv_je,
            Money::new(rv.inv_value_func, recv_ccy),
            var_out,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_sales_delivery(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        _occurred_at: DateTime<Utc>,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if !m.bucket.can_issue_or_deliver() {
            return Err(ErpError::Validation(format!(
                "SalesDelivery (601) cannot ship from {:?} bucket",
                m.bucket
            )));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dep = deplete_stock(
            ledger,
            &source_key,
            part_cfg,
            base_qty.value,
            func_ccy,
            m.consume_reservation,
            m.qty.unit != part_cfg.base_unit,
        )?;

        let cogs_acct = if m.partner_company.is_some() {
            accounts::INTERCOMPANY_SELLER_COGS
        } else {
            accounts::COGS
        };
        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());

        let mut lines = vec![
            JournalLine::debit(
                cogs_acct,
                dep.total_value,
                func_ccy,
                format!("Sales delivery COGS 601 {}", m.reference),
            )
            .with_wbs(eff_wbs.clone())
            .with_partner(m.partner_company.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
        ];
        let mut emitted_inv_credit = false;
        for (acct, amt) in &dep.credit_by_account {
            if !amt.is_zero() {
                lines.push(
                    JournalLine::credit(
                        acct.clone(),
                        *amt,
                        func_ccy,
                        format!("Inventory delivery 601 {}", m.reference),
                    )
                    .with_wbs(eff_wbs.clone())
                    .with_partner(m.partner_company.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
                emitted_inv_credit = true;
            }
        }
        if !emitted_inv_credit {
            let src_inv_acct = source_key.bucket.inventory_account(dep.inventory_class);
            lines.push(
                JournalLine::credit(
                    src_inv_acct,
                    Decimal::ZERO,
                    func_ccy,
                    format!("Inventory delivery 601 {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_partner(m.partner_company.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
        }

        let payload = StockEventPayload {
            movement_type: MovementType::SalesDelivery,
            sap_code: "601".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: dep.depleted_qty,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dep.inventory_class,
            total_value: dep.total_value,
            variance_account: None,
            variance_amount: None,
            source_key: Some(source_key),
            dest_key: None,
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: Decimal::ZERO,
            layer_deltas: dep.layer_deltas,
            reservation_deltas: dep.reservation_deltas,
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), None))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_scrap(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        _occurred_at: DateTime<Utc>,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit | StockBucket::VendorConsignmentKStock { .. }
        ) {
            return Err(ErpError::Validation(format!(
                "cannot scrap {:?} stock directly",
                m.bucket
            )));
        }

        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dep = deplete_stock(
            ledger,
            &source_key,
            part_cfg,
            base_qty.value,
            func_ccy,
            m.consume_reservation,
            m.qty.unit != part_cfg.base_unit,
        )?;

        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());

        let mut dr = JournalLine::debit(
            accounts::SCRAP_CYCLE_VARIANCE,
            dep.total_value,
            func_ccy,
            format!("Scrap write-off 551 {}", m.reference),
        )
        .with_wbs(eff_wbs.clone())
        .with_part(Some(m.part_id.clone()), m.lot_id.clone());
        dr.cost_center = m.cost_center.clone();

        let mut lines = vec![dr];
        let mut emitted_inv_credit = false;
        for (acct, amt) in &dep.credit_by_account {
            if !amt.is_zero() {
                lines.push(
                    JournalLine::credit(
                        acct.clone(),
                        *amt,
                        func_ccy,
                        format!("Inventory scrap 551 {}", m.reference),
                    )
                    .with_wbs(eff_wbs.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
                emitted_inv_credit = true;
            }
        }
        if !emitted_inv_credit {
            let src_inv_acct = source_key.bucket.inventory_account(dep.inventory_class);
            lines.push(
                JournalLine::credit(
                    src_inv_acct,
                    Decimal::ZERO,
                    func_ccy,
                    format!("Inventory scrap 551 {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
        }

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::SCRAP_CYCLE_VARIANCE, dep.total_value, func_ccy);

        let payload = StockEventPayload {
            movement_type: MovementType::Scrap,
            sap_code: "551".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: dep.depleted_qty,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: dep.inventory_class,
            total_value: dep.total_value,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: Some(source_key),
            dest_key: None,
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas: dep.layer_deltas,
            reservation_deltas: dep.reservation_deltas,
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_stock_count(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "cannot post cycle-count adjustment directly to {:?} bucket",
                m.bucket
            )));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let eff_wbs = effective_wbs(&m.bucket, None, m.wbs_id.as_ref());
        let dp = func_ccy.minor_units();

        if base_qty.value > Decimal::ZERO {
            let opening = m.movement_type == MovementType::OpeningStock;
            if opening {
                validate_shelf_count(base_qty)?;
                if m.bucket != StockBucket::Unrestricted || m.unit_cost.is_none() {
                    return Err(ErpError::Validation(
                        "Opening stock requires a unit cost and an unrestricted shelf.".into(),
                    ));
                }
                if ledger.position(&key).is_some() {
                    return Err(ErpError::Validation(
                        "This shelf already has a stock history for that item. Record a count instead.".into(),
                    ));
                }
            }
            ensure_serial_not_on_hand(ledger, &key)?;
            let gain_class = ledger
                .position(&key)
                .filter(|p| p.on_hand > Decimal::ZERO)
                .map(|p| p.inventory_class)
                .unwrap_or(part_cfg.inventory_class);
            let inv_acct = key.bucket.inventory_account(gain_class);
            let gain_val = match part_cfg.valuation_method {
                ValuationMethod::StandardCost { standard_unit_cost } => round_money(
                    checked_mul_dec(
                        base_qty.value,
                        standard_unit_cost,
                        "cycle-count gain standard cost",
                    )?,
                    dp,
                ),
                _ => {
                    if let Some(uc) = m.unit_cost {
                        let tx_total = round_money(
                            checked_mul_dec(m.qty.value, uc, "cycle-count gain value")?,
                            tx_ccy.minor_units(),
                        );
                        if tx_ccy == func_ccy {
                            tx_total
                        } else {
                            round_money(
                                checked_mul_dec(tx_total, fx_rate, "cycle-count gain FX value")?,
                                dp,
                            )
                        }
                    } else if let Some(avg) = ledger
                        .position(&key)
                        .and_then(|p| p.average_unit_cost())
                        .or_else(|| ledger.weighted_average_cost(&m.plant, &m.part_id))
                    {
                        round_money(
                            checked_mul_dec(
                                base_qty.value,
                                avg,
                                "cycle-count gain average cost",
                            )?,
                            dp,
                        )
                    } else {
                        return Err(ErpError::Validation(
                            "positive cycle-count adjustment (701) requires unit_cost when part has no existing cost"
                                .into(),
                        ));
                    }
                }
            };
            let base_uc = match part_cfg.valuation_method {
                ValuationMethod::StandardCost { standard_unit_cost } => standard_unit_cost,
                _ => checked_div_dec(gain_val, base_qty.value, "cycle-count unit cost")?
                    .round_dp(6),
            };
            let layer_id = layer_id_for_receipt(part_cfg.valuation_method, &key, stock_event_id);
            let delta = LayerDelta {
                stock_key: key.clone(),
                layer_id,
                received_at: occurred_at,
                source_event_id: stock_event_id,
                unit_cost: base_uc,
                qty_delta: base_qty.value,
                value_delta: gain_val,
                currency: func_ccy,
                base_unit: part_cfg.base_unit,
                inventory_class: gain_class,
                valuation_method: part_cfg.valuation_method,
            };

            let (label, code, offset) = if opening {
                ("Opening stock", "561", accounts::COMMON_STOCK)
            } else {
                ("Cycle count gain", "701", accounts::SCRAP_CYCLE_VARIANCE)
            };
            let dr = JournalLine::debit(
                inv_acct,
                gain_val,
                func_ccy,
                format!("{label} {code} {}", m.reference),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            let mut cr = JournalLine::credit(
                offset,
                gain_val,
                func_ccy,
                format!("{label} {code} {}", m.reference),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            cr.cost_center = m.cost_center.clone();

            let (var_acct, var_amt, var_out) = if opening {
                (None, None, None)
            } else {
                variance_fields(offset, -gain_val, func_ccy)
            };

            let payload = StockEventPayload {
                movement_type: m.movement_type,
                sap_code: code.to_string(),
                part_id: m.part_id.clone(),
                posting_date: m.posting_date,
                reference: m.reference.clone(),
                base_unit: part_cfg.base_unit,
                base_qty: base_qty.value,
                tx_qty: m.qty,
                currency: func_ccy,
                valuation_method: part_cfg.valuation_method,
                inventory_class: gain_class,
                total_value: gain_val,
                variance_account: var_acct,
                variance_amount: var_amt,
                source_key: None,
                dest_key: Some(key),
                lot_id: m.lot_id.clone(),
                serial_no: m.serial_no.clone(),
                order_id: m.order_id.clone(),
                wbs_id: eff_wbs,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: vec![delta],
                reservation_deltas: vec![],
                journal_event_id,
                paired_event_id: None,
                reason: m.reason.clone(),
            };

            Ok((payload, Some(vec![dr, cr]), var_out))
        } else {
            // SAP 702: Inventory shrinkage / shortage
            let abs_qty = base_qty.value.abs();
            let dep = deplete_stock(
                ledger,
                &key,
                part_cfg,
                abs_qty,
                func_ccy,
                m.consume_reservation,
                m.qty.unit != part_cfg.base_unit,
            )?;

            let mut dr = JournalLine::debit(
                accounts::SCRAP_CYCLE_VARIANCE,
                dep.total_value,
                func_ccy,
                format!("Cycle count shrinkage 702 {}", m.reference),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            dr.cost_center = m.cost_center.clone();

            let mut lines = vec![dr];
            let mut emitted_inv_credit = false;
            for (acct, amt) in &dep.credit_by_account {
                if !amt.is_zero() {
                    lines.push(
                        JournalLine::credit(
                            acct.clone(),
                            *amt,
                            func_ccy,
                            format!("Inventory shrinkage 702 {}", m.reference),
                        )
                        .with_wbs(eff_wbs.clone())
                        .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                    );
                    emitted_inv_credit = true;
                }
            }
            if !emitted_inv_credit {
                let src_inv_acct = key.bucket.inventory_account(dep.inventory_class);
                lines.push(
                    JournalLine::credit(
                        src_inv_acct,
                        Decimal::ZERO,
                        func_ccy,
                        format!("Inventory shrinkage 702 {}", m.reference),
                    )
                    .with_wbs(eff_wbs.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
            }

            let (var_acct, var_amt, var_out) =
                variance_fields(accounts::SCRAP_CYCLE_VARIANCE, dep.total_value, func_ccy);

            let payload = StockEventPayload {
                movement_type: MovementType::CycleCountAdjustment,
                sap_code: "702".to_string(),
                part_id: m.part_id.clone(),
                posting_date: m.posting_date,
                reference: m.reference.clone(),
                base_unit: part_cfg.base_unit,
                base_qty: -dep.depleted_qty,
                tx_qty: m.qty,
                currency: func_ccy,
                valuation_method: part_cfg.valuation_method,
                inventory_class: dep.inventory_class,
                total_value: dep.total_value,
                variance_account: var_acct,
                variance_amount: var_amt,
                source_key: Some(key),
                dest_key: None,
                lot_id: m.lot_id.clone(),
                serial_no: m.serial_no.clone(),
                order_id: m.order_id.clone(),
                wbs_id: eff_wbs,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: dep.layer_deltas,
                reservation_deltas: dep.reservation_deltas,
                journal_event_id,
                paired_event_id: None,
                reason: m.reason.clone(),
            };

            Ok((payload, Some(lines), var_out))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_move_to_quarantine(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::Quarantine
                | StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "MoveToQuarantine (322) invalid source bucket {:?}",
                m.bucket
            )));
        }
        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            dest_loc,
            m.part_id.clone(),
            StockBucket::Quarantine,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::MoveToQuarantine,
            "322",
            source_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_release_from_quarantine(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if !matches!(m.bucket, StockBucket::Quarantine) {
            return Err(ErpError::Validation(format!(
                "ReleaseFromQuarantine (321) requires Quarantine source bucket, got {:?}",
                m.bucket
            )));
        }
        let dest_bucket = m.dest_bucket.clone().unwrap_or(StockBucket::Unrestricted);
        if matches!(
            dest_bucket,
            StockBucket::Quarantine
                | StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "ReleaseFromQuarantine (321) invalid destination bucket {:?}",
                dest_bucket
            )));
        }

        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            StockBucket::Quarantine,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            dest_loc,
            m.part_id.clone(),
            dest_bucket,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::ReleaseFromQuarantine,
            "321",
            source_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    fn build_reserve(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
    ) -> ErpResult<BuiltMovement> {
        if !m.bucket.can_reserve() {
            return Err(ErpError::Validation(format!(
                "cannot reserve stock in {:?} bucket",
                m.bucket
            )));
        }
        let key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let on_hand = ledger.on_hand(&key);
        let reserved = ledger.reserved(&key);
        let avail = ledger
            .position(&key)
            .map(|p| p.verified_available())
            .transpose()?
            .unwrap_or(Decimal::ZERO);
        let scale = on_hand
            .normalize()
            .scale()
            .max(reserved.normalize().scale())
            .max(base_qty.value.normalize().scale());
        let next = bomcad_erp_kernel::reservation::reserve(
            dec_to_u128(on_hand, scale, "reserve on_hand", m.part_id.as_str())?,
            dec_to_u128(reserved, scale, "reserve reserved", m.part_id.as_str())?,
            dec_to_u128(base_qty.value, scale, "reserve qty", m.part_id.as_str())?,
        )
        .map_err(|err| match err {
            bomcad_erp_kernel::reservation::ReservationError::ZeroQuantity => {
                ErpError::Validation(format!("reserve quantity must be positive for part '{}'", m.part_id))
            }
            bomcad_erp_kernel::reservation::ReservationError::CorruptState { .. } => {
                ErpError::Validation(format!(
                    "corrupt reservation state for part '{}': reserved={} exceeds on_hand={}",
                    m.part_id, reserved, on_hand
                ))
            }
            bomcad_erp_kernel::reservation::ReservationError::InsufficientAvailable { .. }
            | bomcad_erp_kernel::reservation::ReservationError::InsufficientReserved { .. } => {
                ErpError::Validation(format!(
                    "insufficient available stock to reserve for part '{}': available={}, requested={}",
                    m.part_id, avail, base_qty.value
                ))
            }
        })?;
        debug_assert!(next.reserved() <= next.on_hand() && next.available() == next.on_hand() - next.reserved());

        let res_delta = ReservationDelta {
            stock_key: key.clone(),
            reserved_delta: base_qty.value,
            base_unit: part_cfg.base_unit,
            currency: func_ccy,
            inventory_class: part_cfg.inventory_class,
            valuation_method: part_cfg.valuation_method,
        };

        let payload = StockEventPayload {
            movement_type: MovementType::Reserve,
            sap_code: "RES".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: part_cfg.inventory_class,
            total_value: Decimal::ZERO,
            variance_account: None,
            variance_amount: None,
            source_key: Some(key),
            dest_key: None,
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: effective_wbs(&m.bucket, None, m.wbs_id.as_ref()),
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![],
            reservation_deltas: vec![res_delta],
            journal_event_id: None,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, None, None))
    }

    fn build_unreserve(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
    ) -> ErpResult<BuiltMovement> {
        let key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let on_hand = ledger.on_hand(&key);
        let currently_reserved = ledger.reserved(&key);
        let scale = on_hand
            .normalize()
            .scale()
            .max(currently_reserved.normalize().scale())
            .max(base_qty.value.normalize().scale());
        let next = bomcad_erp_kernel::reservation::release(
            dec_to_u128(on_hand, scale, "unreserve on_hand", m.part_id.as_str())?,
            dec_to_u128(currently_reserved, scale, "unreserve reserved", m.part_id.as_str())?,
            dec_to_u128(base_qty.value, scale, "unreserve qty", m.part_id.as_str())?,
        )
        .map_err(|err| match err {
            bomcad_erp_kernel::reservation::ReservationError::ZeroQuantity => {
                ErpError::Validation(format!("unreserve quantity must be positive for part '{}'", m.part_id))
            }
            bomcad_erp_kernel::reservation::ReservationError::CorruptState { .. } => {
                ErpError::Validation(format!(
                    "corrupt reservation state for part '{}': reserved={} exceeds on_hand={}",
                    m.part_id, currently_reserved, on_hand
                ))
            }
            bomcad_erp_kernel::reservation::ReservationError::InsufficientReserved { .. }
            | bomcad_erp_kernel::reservation::ReservationError::InsufficientAvailable { .. } => {
                ErpError::Validation(format!(
                    "cannot unreserve {} for part '{}': only {} reserved",
                    base_qty.value, m.part_id, currently_reserved
                ))
            }
        })?;
        debug_assert!(next.reserved() <= next.on_hand());

        let res_delta = ReservationDelta {
            stock_key: key.clone(),
            reserved_delta: -base_qty.value,
            base_unit: part_cfg.base_unit,
            currency: func_ccy,
            inventory_class: part_cfg.inventory_class,
            valuation_method: part_cfg.valuation_method,
        };

        let payload = StockEventPayload {
            movement_type: MovementType::Unreserve,
            sap_code: "UNRES".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: base_qty.value,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: part_cfg.inventory_class,
            total_value: Decimal::ZERO,
            variance_account: None,
            variance_amount: None,
            source_key: Some(key),
            dest_key: None,
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: effective_wbs(&m.bucket, None, m.wbs_id.as_ref()),
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![],
            reservation_deltas: vec![res_delta],
            journal_event_id: None,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, None, None))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_value_preserving_transfer(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        movement_type: MovementType,
        sap_code: &str,
        source_key: StockKey,
        dest_key: StockKey,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        let dep = deplete_stock(
            ledger,
            &source_key,
            part_cfg,
            base_qty.value,
            func_ccy,
            m.consume_reservation,
            m.qty.unit != part_cfg.base_unit,
        )?;
        let eff_qty = dep.depleted_qty;

        let active_method = ledger
            .position(&source_key)
            .map(|p| p.valuation_method)
            .unwrap_or(part_cfg.valuation_method);
        let dest_class = ledger
            .position(&dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class)
            .unwrap_or_else(|| {
                if matches!(
                    dest_key.bucket,
                    StockBucket::InTransit | StockBucket::AtSubcontractor { .. }
                ) {
                    dep.inventory_class
                } else {
                    part_cfg.inventory_class
                }
            });
        let mut layer_deltas = dep.layer_deltas;
        match active_method {
            ValuationMethod::Fifo => {
                for (idx, (src_layer, take_qty, taken_val)) in
                    dep.consumed_slices.into_iter().enumerate()
                {
                    layer_deltas.push(LayerDelta {
                        stock_key: dest_key.clone(),
                        layer_id: format!("L-{stock_event_id}-{idx}"),
                        received_at: src_layer.received_at,
                        source_event_id: src_layer.source_event_id,
                        unit_cost: src_layer.unit_cost,
                        qty_delta: take_qty,
                        value_delta: taken_val,
                        currency: func_ccy,
                        base_unit: part_cfg.base_unit,
                        inventory_class: dest_class,
                        valuation_method: active_method,
                    });
                }
            }
            ValuationMethod::MovingAverage => {
                let uc = if eff_qty > Decimal::ZERO {
                    checked_div_dec(dep.total_value, eff_qty, "transfer moving-average unit cost")?
                        .round_dp(6)
                } else {
                    Decimal::ZERO
                };
                layer_deltas.push(LayerDelta {
                    stock_key: dest_key.clone(),
                    layer_id: format!("MA:{}", dest_key.pool_slug()),
                    received_at: occurred_at,
                    source_event_id: stock_event_id,
                    unit_cost: uc,
                    qty_delta: eff_qty,
                    value_delta: dep.total_value,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: dest_class,
                    valuation_method: active_method,
                });
            }
            ValuationMethod::StandardCost { standard_unit_cost } => {
                layer_deltas.push(LayerDelta {
                    stock_key: dest_key.clone(),
                    layer_id: format!("STD:{}", dest_key.pool_slug()),
                    received_at: occurred_at,
                    source_event_id: stock_event_id,
                    unit_cost: standard_unit_cost,
                    qty_delta: eff_qty,
                    value_delta: dep.total_value,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: dest_class,
                    valuation_method: active_method,
                });
            }
        }

        let dest_inv_acct = dest_key.bucket.inventory_account(dest_class);
        let src_wbs = source_key.bucket.wbs_id().cloned();
        let dest_wbs = dest_key.bucket.wbs_id().cloned();
        let eff_wbs = effective_wbs(&source_key.bucket, Some(&dest_key.bucket), m.wbs_id.as_ref());

        let mut lines = vec![
            JournalLine::debit(
                dest_inv_acct,
                dep.total_value,
                func_ccy,
                format!("Transfer in ({sap_code}) {}", m.reference),
            )
            .with_wbs(dest_wbs)
            .with_partner(m.partner_company.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
        ];
        let mut emitted_inv_credit = false;
        for (acct, amt) in &dep.credit_by_account {
            if !amt.is_zero() {
                lines.push(
                    JournalLine::credit(
                        acct.clone(),
                        *amt,
                        func_ccy,
                        format!("Transfer out ({sap_code}) {}", m.reference),
                    )
                    .with_wbs(src_wbs.clone())
                    .with_partner(m.partner_company.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
                emitted_inv_credit = true;
            }
        }
        if !emitted_inv_credit {
            let src_inv_acct = source_key.bucket.inventory_account(dep.inventory_class);
            lines.push(
                JournalLine::credit(
                    src_inv_acct,
                    Decimal::ZERO,
                    func_ccy,
                    format!("Transfer out ({sap_code}) {}", m.reference),
                )
                .with_wbs(src_wbs)
                .with_partner(m.partner_company.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
        }

        let payload = StockEventPayload {
            movement_type,
            sap_code: sap_code.to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: eff_qty,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: part_cfg.valuation_method,
            inventory_class: part_cfg.inventory_class,
            total_value: dep.total_value,
            variance_account: None,
            variance_amount: None,
            source_key: Some(source_key),
            dest_key: Some(dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: Decimal::ZERO,
            layer_deltas,
            reservation_deltas: dep.reservation_deltas,
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), None))
    }

    /// SAP `541`: Transfers components/WIP from plant inventory (`1300`/`1310`/`1320`/`1330`)
    /// to `StockBucket::AtSubcontractor { vendor_id }` (`1315`), preserving exact FIFO layer cost.
    #[allow(clippy::too_many_arguments)]
    fn build_transfer_to_subcontractor(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        func_ccy: Currency,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if !m.bucket.can_issue_or_deliver() {
            return Err(ErpError::Validation(format!(
                "TransferToSubcontractor (541) cannot issue from {:?} bucket",
                m.bucket
            )));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let dest_bucket = m.dest_bucket.clone().ok_or_else(|| {
            ErpError::Validation(
                "TransferToSubcontractor (541) requires dest_bucket = StockBucket::AtSubcontractor { vendor_id }"
                    .into(),
            )
        })?;
        match &dest_bucket {
            StockBucket::AtSubcontractor { vendor_id } if !vendor_id.trim().is_empty() => {}
            StockBucket::AtSubcontractor { .. } => {
                return Err(ErpError::Validation(
                    "TransferToSubcontractor (541) requires a non-empty vendor_id".into(),
                ));
            }
            other => {
                return Err(ErpError::Validation(format!(
                    "TransferToSubcontractor (541) requires StockBucket::AtSubcontractor dest_bucket, got {other:?}"
                )));
            }
        }

        let dest_plant = m.dest_plant.clone().unwrap_or_else(|| m.plant.clone());
        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());

        let source_key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            dest_plant,
            dest_loc,
            m.part_id.clone(),
            dest_bucket,
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        Self::build_value_preserving_transfer(
            ledger,
            part_cfg,
            m,
            MovementType::TransferToSubcontractor,
            "541",
            source_key,
            dest_key,
            base_qty,
            func_ccy,
            occurred_at,
            stock_event_id,
            journal_event_id,
        )
    }

    /// SAP `543` / `101-SUB`: Receives processed stock back from `StockBucket::AtSubcontractor`
    /// (`1315`) into WIP (`1310`) or FG (`1320`) (or Raw `1300` / Q-Stock `1330`) while atomically
    /// capitalizing the outside-processing vendor service fee (`Dr 1310/1320 / Cr 2110 GR/IR`)
    /// directly into the received FIFO/MovingAverage cost layers so subledger == GL with `0.00` variance.
    #[allow(clippy::too_many_arguments)]
    fn build_receive_from_subcontractor(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        base_qty: Qty,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        occurred_at: DateTime<Utc>,
        stock_event_id: EventId,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        let vendor_id = match &m.bucket {
            StockBucket::AtSubcontractor { vendor_id } if !vendor_id.trim().is_empty() => {
                vendor_id.clone()
            }
            StockBucket::AtSubcontractor { .. } => {
                return Err(ErpError::Validation(
                    "ReceiveFromSubcontractor (101-SUB) requires non-empty subcontractor vendor_id"
                        .into(),
                ));
            }
            other => {
                return Err(ErpError::Validation(format!(
                    "ReceiveFromSubcontractor (101-SUB) requires StockBucket::AtSubcontractor source bucket, got {other:?}"
                )));
            }
        };

        let dest_bucket = m.dest_bucket.clone().unwrap_or(StockBucket::Unrestricted);
        if matches!(
            dest_bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "ReceiveFromSubcontractor (101-SUB) invalid destination bucket {dest_bucket:?}"
            )));
        }
        validate_q_stock_wbs(&dest_bucket, m.wbs_id.as_ref())?;

        let src_plant = m.source_plant.clone().unwrap_or_else(|| m.plant.clone());
        let src_loc = m
            .source_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());
        let dest_plant = m.dest_plant.clone().unwrap_or_else(|| m.plant.clone());
        let dest_loc = m
            .dest_storage_location
            .clone()
            .unwrap_or_else(|| m.storage_location.clone());

        let source_key = StockKey::new(
            m.company.clone(),
            src_plant,
            src_loc,
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let dest_key = StockKey::new(
            m.company.clone(),
            dest_plant,
            dest_loc,
            m.part_id.clone(),
            dest_bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );

        let dep = deplete_stock(
            ledger,
            &source_key,
            part_cfg,
            base_qty.value,
            func_ccy,
            false,
            m.qty.unit != part_cfg.base_unit,
        )?;
        let eff_qty = dep.depleted_qty;

        let active_method = ledger
            .position(&source_key)
            .map(|p| p.valuation_method)
            .unwrap_or(part_cfg.valuation_method);

        let existing_dest_class = ledger
            .position(&dest_key)
            .filter(|p| p.on_hand > Decimal::ZERO)
            .map(|p| p.inventory_class);
        let dest_class = match (m.dest_inventory_class, existing_dest_class) {
            (Some(req_cls), Some(cur_cls))
                if req_cls != cur_cls
                    && matches!(
                        active_method,
                        ValuationMethod::MovingAverage | ValuationMethod::StandardCost { .. }
                    ) =>
            {
                return Err(ErpError::Validation(format!(
                    "ReceiveFromSubcontractor dest_inventory_class {:?} conflicts with existing {:?} pooled position at {}/{}; use a separate storage location",
                    req_cls, cur_cls, dest_key.plant, dest_key.storage_location
                )));
            }
            (Some(req_cls), _) => req_cls,
            (None, Some(cur_cls)) => cur_cls,
            (None, None) => part_cfg.inventory_class,
        };

        // Resolve outside-processing vendor service fee (either explicit total or per-unit cost).
        let fee_tx = if let Some(total_fee) = m.service_fee_total {
            round_money(total_fee, tx_ccy.minor_units())
        } else if let Some(uc) = m.unit_cost {
            round_money(
                checked_mul_dec(m.qty.value, uc, "subcontract service fee")?,
                tx_ccy.minor_units(),
            )
        } else {
            Decimal::ZERO
        };
        let fee_func = if tx_ccy == func_ccy {
            fee_tx
        } else {
            round_money(
                checked_mul_dec(fee_tx, fx_rate, "subcontract service fee FX conversion")?,
                func_ccy.minor_units(),
            )
        };

        let dp = func_ccy.minor_units();
        let actual_total_func = checked_add_dec(
            dep.total_value,
            fee_func,
            "ReceiveFromSubcontractor total capitalized value",
        )?;

        let mut layer_deltas = dep.layer_deltas;
        let (dest_inv_value, variance_func) = match active_method {
            ValuationMethod::Fifo => {
                let weights: Vec<Decimal> =
                    dep.consumed_slices.iter().map(|(_, q, _)| *q).collect();
                let fee_shares = Weights::new(&weights)?
                    .by_running_total(Money::new(fee_func, func_ccy))?;
                for (idx, ((src_layer, take_qty, taken_val), slice_fee)) in dep
                    .consumed_slices
                    .into_iter()
                    .zip(fee_shares.into_iter())
                    .enumerate()
                {
                    let new_val = checked_add_dec(
                        taken_val,
                        slice_fee,
                        "FIFO subcontract layer capitalized value",
                    )?;
                    let new_uc = if take_qty > Decimal::ZERO {
                        checked_div_dec(
                            new_val,
                            take_qty,
                            "FIFO subcontract capitalized unit cost",
                        )?
                        .round_dp(6)
                    } else {
                        src_layer.unit_cost
                    };
                    layer_deltas.push(LayerDelta {
                        stock_key: dest_key.clone(),
                        layer_id: format!("L-{stock_event_id}-{idx}"),
                        received_at: src_layer.received_at,
                        source_event_id: stock_event_id,
                        unit_cost: new_uc,
                        qty_delta: take_qty,
                        value_delta: new_val,
                        currency: func_ccy,
                        base_unit: part_cfg.base_unit,
                        inventory_class: dest_class,
                        valuation_method: active_method,
                    });
                }
                (actual_total_func, Decimal::ZERO)
            }
            ValuationMethod::MovingAverage => {
                let new_uc = if eff_qty > Decimal::ZERO {
                    checked_div_dec(
                        actual_total_func,
                        eff_qty,
                        "MovingAverage subcontract capitalized unit cost",
                    )?
                    .round_dp(6)
                } else {
                    Decimal::ZERO
                };
                layer_deltas.push(LayerDelta {
                    stock_key: dest_key.clone(),
                    layer_id: format!("MA:{}", dest_key.pool_slug()),
                    received_at: occurred_at,
                    source_event_id: stock_event_id,
                    unit_cost: new_uc,
                    qty_delta: eff_qty,
                    value_delta: actual_total_func,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: dest_class,
                    valuation_method: active_method,
                });
                (actual_total_func, Decimal::ZERO)
            }
            ValuationMethod::StandardCost { standard_unit_cost } => {
                let std_val = round_money(
                    checked_mul_dec(
                        eff_qty,
                        standard_unit_cost,
                        "StandardCost subcontract receipt valuation",
                    )?,
                    dp,
                );
                let var = checked_sub_dec(
                    actual_total_func,
                    std_val,
                    "StandardCost subcontract PPV",
                )?;
                layer_deltas.push(LayerDelta {
                    stock_key: dest_key.clone(),
                    layer_id: format!("STD:{}", dest_key.pool_slug()),
                    received_at: occurred_at,
                    source_event_id: stock_event_id,
                    unit_cost: standard_unit_cost,
                    qty_delta: eff_qty,
                    value_delta: std_val,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: dest_class,
                    valuation_method: active_method,
                });
                (std_val, var)
            }
        };

        let dest_inv_acct = dest_key.bucket.inventory_account(dest_class);
        let eff_wbs = effective_wbs(&dest_key.bucket, None, m.wbs_id.as_ref());

        let mut lines = Vec::new();
        if matches!(active_method, ValuationMethod::StandardCost { .. }) {
            // Standard-cost receipt: Dr Dest Inv (std_val) / Dr or Cr 5100 PPV / Cr 1315 (material) / Cr 2110 (service fee)
            lines.push(
                JournalLine::debit(
                    dest_inv_acct.clone(),
                    dest_inv_value,
                    func_ccy,
                    format!("Subcontract receipt 101-SUB ({vendor_id}) {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
            if variance_func > Decimal::ZERO {
                let mut l = JournalLine::debit(
                    accounts::PURCHASE_PRICE_VARIANCE,
                    variance_func,
                    func_ccy,
                    format!("Subcontract PPV 101-SUB ({vendor_id}) {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone());
                l.cost_center = m.cost_center.clone();
                lines.push(l);
            } else if variance_func < Decimal::ZERO {
                let mut l = JournalLine::credit(
                    accounts::PURCHASE_PRICE_VARIANCE,
                    -variance_func,
                    func_ccy,
                    format!(
                        "Subcontract PPV (favorable) 101-SUB ({vendor_id}) {}",
                        m.reference
                    ),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone());
                l.cost_center = m.cost_center.clone();
                lines.push(l);
            }
            lines.push(
                JournalLine::credit(
                    accounts::INVENTORY_AT_SUBCONTRACTOR,
                    dep.total_value,
                    func_ccy,
                    format!("Subcontract consumption 543 ({vendor_id}) {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
            if !fee_func.is_zero() {
                lines.push(
                    JournalLine::credit(
                        accounts::GR_IR_CLEARING,
                        fee_func,
                        func_ccy,
                        format!(
                            "Outside-processing service accrual ({vendor_id}) {}",
                            m.reference
                        ),
                    )
                    .with_wbs(eff_wbs.clone())
                    .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
                );
            }
        } else {
            // Leg 1 (543 material return): Dr Dest Inv (1310/1320/1330) / Cr 1315 AtSubcontractor
            lines.push(
                JournalLine::debit(
                    dest_inv_acct.clone(),
                    dep.total_value,
                    func_ccy,
                    format!(
                        "Subcontract material return 101-SUB ({vendor_id}) {}",
                        m.reference
                    ),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
            lines.push(
                JournalLine::credit(
                    accounts::INVENTORY_AT_SUBCONTRACTOR,
                    dep.total_value,
                    func_ccy,
                    format!("Clear subcontractor stock 543 ({vendor_id}) {}", m.reference),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone()),
            );
            // Leg 2 (service fee capitalization): Dr Dest Inv (1310/1320/1330) / Cr 2110 GR/IR
            if !fee_func.is_zero() || !fee_tx.is_zero() {
                let mut dr_fee = JournalLine::debit(
                    dest_inv_acct,
                    fee_tx,
                    tx_ccy,
                    format!(
                        "Outside-processing fee capitalization ({vendor_id}) {}",
                        m.reference
                    ),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone());
                dr_fee.functional_currency = func_ccy;
                dr_fee.functional_debit = fee_func;
                dr_fee.functional_credit = Decimal::ZERO;

                let mut cr_grir = JournalLine::credit(
                    accounts::GR_IR_CLEARING,
                    fee_tx,
                    tx_ccy,
                    format!(
                        "Outside-processing GR/IR accrual ({vendor_id}) {}",
                        m.reference
                    ),
                )
                .with_wbs(eff_wbs.clone())
                .with_part(Some(m.part_id.clone()), m.lot_id.clone());
                cr_grir.functional_currency = func_ccy;
                cr_grir.functional_debit = Decimal::ZERO;
                cr_grir.functional_credit = fee_func;

                lines.push(dr_fee);
                lines.push(cr_grir);
            }
        }

        let (var_acct, var_amt, var_out) =
            variance_fields(accounts::PURCHASE_PRICE_VARIANCE, variance_func, func_ccy);

        let payload = StockEventPayload {
            movement_type: MovementType::ReceiveFromSubcontractor,
            sap_code: "101-SUB".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: eff_qty,
            tx_qty: m.qty,
            currency: func_ccy,
            valuation_method: active_method,
            inventory_class: dest_class,
            total_value: dest_inv_value,
            variance_account: var_acct,
            variance_amount: var_amt,
            source_key: Some(source_key),
            dest_key: Some(dest_key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: Decimal::ZERO,
            layer_deltas,
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), var_out))
    }

    /// Capitalizes landed cost charges (freight, customs brokerage, Section 301 tariffs) onto open
    /// FIFO/MovingAverage inventory layers (`Dr 1300/1330 / Cr 2110 GR/IR`), raising FIFO unit cost
    /// while preserving exact `0.00` subledger-to-GL reconciliation.
    #[allow(clippy::too_many_arguments)]
    fn build_landed_cost_capitalization(
        ledger: &StockLedger,
        part_cfg: &PartValuationConfig,
        m: &MovementRequest,
        tx_ccy: Currency,
        func_ccy: Currency,
        fx_rate: Decimal,
        journal_event_id: Option<EventId>,
    ) -> ErpResult<BuiltMovement> {
        if matches!(
            m.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns
        ) {
            return Err(ErpError::Validation(format!(
                "LandedCostCapitalization cannot target {:?} bucket",
                m.bucket
            )));
        }
        validate_q_stock_wbs(&m.bucket, m.wbs_id.as_ref())?;

        let raw_amount = m.service_fee_total.ok_or_else(|| {
            ErpError::Validation(
                "LandedCostCapitalization requires service_fee_total > 0".into(),
            )
        })?;
        let amount_tx = round_money(raw_amount, tx_ccy.minor_units());
        if amount_tx <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "LandedCostCapitalization amount must be positive, got {amount_tx}"
            )));
        }
        let amount_func = if tx_ccy == func_ccy {
            amount_tx
        } else {
            round_money(
                checked_mul_dec(amount_tx, fx_rate, "landed cost FX conversion")?,
                func_ccy.minor_units(),
            )
        };

        let key = StockKey::new(
            m.company.clone(),
            m.plant.clone(),
            m.storage_location.clone(),
            m.part_id.clone(),
            m.bucket.clone(),
            m.lot_id.clone(),
            m.serial_no.clone(),
        );
        let pos = ledger.position(&key).ok_or_else(|| {
            ErpError::Validation(format!(
                "LandedCostCapitalization: no on-hand stock for part '{}' in {:?} at {}/{}",
                key.part_id, key.bucket, key.plant, key.storage_location
            ))
        })?;
        if matches!(pos.valuation_method, ValuationMethod::StandardCost { .. }) {
            return Err(ErpError::Validation(format!(
                "LandedCostCapitalization cannot capitalize into StandardCost part '{}'; post landed cost variance to PPV",
                key.part_id
            )));
        }

        let target_layers: Vec<&CostLayer> = if let Some(ref tid) = m.target_layer_id {
            let l = pos
                .layers
                .iter()
                .find(|l| l.layer_id == *tid && l.remaining_qty > Decimal::ZERO)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "LandedCostCapitalization: open layer '{tid}' not found on part '{}'",
                        key.part_id
                    ))
                })?;
            vec![l]
        } else {
            let open: Vec<&CostLayer> = pos
                .layers
                .iter()
                .filter(|l| l.remaining_qty > Decimal::ZERO)
                .collect();
            if open.is_empty() {
                return Err(ErpError::Validation(format!(
                    "LandedCostCapitalization: no open positive cost layers for part '{}'",
                    key.part_id
                )));
            }
            open
        };

        let weights: Vec<Decimal> = target_layers.iter().map(|l| l.remaining_qty).collect();
        let weights = Weights::new(&weights)?;
        let fn_shares = weights.by_running_total(Money::new(amount_func, func_ccy))?;
        let tx_shares = if tx_ccy == func_ccy {
            fn_shares.clone()
        } else {
            weights.by_running_total(Money::new(amount_tx, tx_ccy))?
        };

        let mut layer_deltas = Vec::with_capacity(target_layers.len());
        let mut by_account_fn: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut by_account_tx: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        for ((layer, fn_share), tx_share) in target_layers
            .iter()
            .zip(fn_shares.into_iter())
            .zip(tx_shares.into_iter())
        {
            if fn_share.is_zero() && tx_share.is_zero() {
                continue;
            }
            let cls = layer.inventory_class.unwrap_or(pos.inventory_class);
            let new_val = checked_add_dec(
                layer.remaining_value,
                fn_share,
                "landed cost layer capitalized value",
            )?;
            let new_uc = checked_div_dec(
                new_val,
                layer.remaining_qty,
                "landed cost layer capitalized unit cost",
            )?
            .round_dp(6);
            layer_deltas.push(LayerDelta {
                stock_key: key.clone(),
                layer_id: layer.layer_id.clone(),
                received_at: layer.received_at,
                source_event_id: layer.source_event_id,
                unit_cost: new_uc,
                qty_delta: Decimal::ZERO,
                value_delta: fn_share,
                currency: func_ccy,
                base_unit: pos.base_unit,
                inventory_class: cls,
                valuation_method: pos.valuation_method,
            });
            let acct = key.bucket.inventory_account(cls);
            *by_account_fn.entry(acct.clone()).or_insert(Decimal::ZERO) += fn_share;
            *by_account_tx.entry(acct).or_insert(Decimal::ZERO) += tx_share;
        }

        let eff_wbs = effective_wbs(&key.bucket, None, m.wbs_id.as_ref());
        let mut lines = Vec::new();
        for (acct, fn_amt) in &by_account_fn {
            let tx_amt = by_account_tx.get(acct).copied().unwrap_or(Decimal::ZERO);
            let mut dr = JournalLine::debit(
                acct.clone(),
                tx_amt,
                tx_ccy,
                format!("Landed cost capitalization {}", m.reference),
            )
            .with_wbs(eff_wbs.clone())
            .with_part(Some(m.part_id.clone()), m.lot_id.clone());
            dr.functional_currency = func_ccy;
            dr.functional_debit = *fn_amt;
            dr.functional_credit = Decimal::ZERO;
            lines.push(dr);
        }
        let mut cr = JournalLine::credit(
            accounts::GR_IR_CLEARING,
            amount_tx,
            tx_ccy,
            format!("Landed cost GR/IR clearing {}", m.reference),
        )
        .with_wbs(eff_wbs.clone())
        .with_part(Some(m.part_id.clone()), m.lot_id.clone());
        cr.functional_currency = func_ccy;
        cr.functional_debit = Decimal::ZERO;
        cr.functional_credit = amount_func;
        lines.push(cr);

        let payload = StockEventPayload {
            movement_type: MovementType::LandedCostCapitalization,
            sap_code: "LC-CAP".to_string(),
            part_id: m.part_id.clone(),
            posting_date: m.posting_date,
            reference: m.reference.clone(),
            base_unit: part_cfg.base_unit,
            base_qty: Decimal::ZERO,
            tx_qty: Qty::new(Decimal::ZERO, part_cfg.base_unit),
            currency: func_ccy,
            valuation_method: pos.valuation_method,
            inventory_class: pos.inventory_class,
            total_value: amount_func,
            variance_account: None,
            variance_amount: None,
            source_key: None,
            dest_key: Some(key),
            lot_id: m.lot_id.clone(),
            serial_no: m.serial_no.clone(),
            order_id: m.order_id.clone(),
            wbs_id: eff_wbs,
            partner_company: m.partner_company.clone(),
            wip_delta: Decimal::ZERO,
            layer_deltas,
            reservation_deltas: vec![],
            journal_event_id,
            paired_event_id: None,
            reason: m.reason.clone(),
        };

        Ok((payload, Some(lines), None))
    }
}

// ============================================================================
// Pure valuation, validation & journal helpers
// ============================================================================

fn round_money(val: Decimal, dp: u32) -> Decimal {
    val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

fn resolve_occurred_at(
    ledger: &StockLedger,
    posting_date: NaiveDate,
    explicit: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    if let Some(ts) = explicit {
        return ts;
    }
    let base = posting_date
        .and_hms_opt(0, 0, 0)
        .expect("valid midnight")
        .and_utc();
    match ledger.max_occurred_at_on_date(posting_date) {
        Some(max_ts) if max_ts >= base => max_ts + chrono::Duration::milliseconds(1),
        _ => base,
    }
}

fn resolve_fx_rate(
    policy: &LedgerPolicy,
    from: Currency,
    to: Currency,
    date: NaiveDate,
    explicit: Option<Decimal>,
) -> ErpResult<Decimal> {
    if from == to {
        return Ok(Decimal::ONE);
    }
    if let Some(rate) = explicit {
        if rate <= Decimal::ZERO {
            return Err(ErpError::Validation("fx_rate must be positive".into()));
        }
        return Ok(rate);
    }
    policy.fx_table.rate(from, to, date)
}

fn validate_q_stock_wbs(bucket: &StockBucket, explicit_wbs: Option<&WbsId>) -> ErpResult<()> {
    if let (StockBucket::ProjectQStock(bw), Some(ew)) = (bucket, explicit_wbs)
        && bw != ew
    {
        return Err(ErpError::Validation(format!(
            "Q-stock WBS mismatch: bucket is '{bw}', movement specifies '{ew}'"
        )));
    }
    Ok(())
}

fn effective_wbs(
    primary: &StockBucket,
    secondary: Option<&StockBucket>,
    explicit: Option<&WbsId>,
) -> Option<WbsId> {
    explicit
        .cloned()
        .or_else(|| primary.wbs_id().cloned())
        .or_else(|| secondary.and_then(|b| b.wbs_id().cloned()))
}

fn ensure_serial_not_on_hand(ledger: &StockLedger, key: &StockKey) -> ErpResult<()> {
    if let Some(sn) = &key.serial_no
        && let Some(pos) = ledger.active_serial_position(sn)
    {
        return Err(ErpError::Validation(format!(
            "serial '{}' is already on hand at {}/{}/{:?}",
            sn, pos.key.plant, pos.key.storage_location, pos.key.bucket
        )));
    }
    Ok(())
}

fn layer_id_for_receipt(
    method: ValuationMethod,
    key: &StockKey,
    stock_event_id: EventId,
) -> String {
    match method {
        ValuationMethod::Fifo => format!("L-{stock_event_id}-0"),
        ValuationMethod::MovingAverage => format!("MA:{}", key.pool_slug()),
        ValuationMethod::StandardCost { .. } => format!("STD:{}", key.pool_slug()),
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_receipt_valuation(
    dest_key: &StockKey,
    part_cfg: &PartValuationConfig,
    qty_base: Decimal,
    tx_qty: Decimal,
    tx_unit_cost: Decimal,
    tx_ccy: Currency,
    func_ccy: Currency,
    fx_rate: Decimal,
    occurred_at: DateTime<Utc>,
    stock_event_id: EventId,
) -> ErpResult<ReceiptValuation> {
    let actual_tx = round_money(
        checked_mul_dec(tx_qty, tx_unit_cost, "receipt valuation transaction total")?,
        tx_ccy.minor_units(),
    );
    let actual_func = if tx_ccy == func_ccy {
        actual_tx
    } else {
        round_money(
            checked_mul_dec(actual_tx, fx_rate, "receipt valuation FX conversion")?,
            func_ccy.minor_units(),
        )
    };
    let mut rv = compute_receipt_valuation_from_total(
        dest_key,
        part_cfg,
        qty_base,
        actual_func,
        tx_unit_cost,
        func_ccy,
        occurred_at,
        stock_event_id,
    )?;
    rv.actual_value_tx = actual_tx;
    Ok(rv)
}

#[allow(clippy::too_many_arguments)]
fn compute_receipt_valuation_from_total(
    dest_key: &StockKey,
    part_cfg: &PartValuationConfig,
    qty_base: Decimal,
    actual_func: Decimal,
    _tx_unit_cost: Decimal,
    func_ccy: Currency,
    occurred_at: DateTime<Utc>,
    stock_event_id: EventId,
) -> ErpResult<ReceiptValuation> {
    let dp = func_ccy.minor_units();
    let (inv_value_func, base_unit_cost, variance_func) = match part_cfg.valuation_method {
        ValuationMethod::Fifo | ValuationMethod::MovingAverage => {
            let uc = if qty_base > Decimal::ZERO {
                checked_div_dec(actual_func, qty_base, "receipt unit cost")?.round_dp(6)
            } else {
                Decimal::ZERO
            };
            (actual_func, uc, Decimal::ZERO)
        }
        ValuationMethod::StandardCost { standard_unit_cost } => {
            let std_val = round_money(
                checked_mul_dec(
                    qty_base,
                    standard_unit_cost,
                    "receipt standard-cost valuation",
                )?,
                dp,
            );
            let var = checked_sub_dec(actual_func, std_val, "receipt purchase price variance")?;
            (std_val, standard_unit_cost, var)
        }
    };

    let layer_id = layer_id_for_receipt(part_cfg.valuation_method, dest_key, stock_event_id);
    let layer_delta = LayerDelta {
        stock_key: dest_key.clone(),
        layer_id,
        received_at: occurred_at,
        source_event_id: stock_event_id,
        unit_cost: base_unit_cost,
        qty_delta: qty_base,
        value_delta: inv_value_func,
        currency: func_ccy,
        base_unit: part_cfg.base_unit,
        inventory_class: part_cfg.inventory_class,
        valuation_method: part_cfg.valuation_method,
    };

    Ok(ReceiptValuation {
        inv_value_func,
        actual_value_func: actual_func,
        actual_value_tx: actual_func,
        variance_func,
        layer_delta,
    })
}

fn dec_to_u128(d: Decimal, scale: u32, label: &str, part_id: &str) -> ErpResult<u128> {
    let norm = d.normalize();
    if norm.is_sign_negative() {
        return Err(ErpError::Validation(format!(
            "negative {label} ({d}) for part '{part_id}'"
        )));
    }
    let factor = 10u128.checked_pow(scale - norm.scale()).ok_or_else(|| {
        ErpError::Validation(format!("{label} scale overflow for '{part_id}'"))
    })?;
    norm.mantissa()
        .unsigned_abs()
        .checked_mul(factor)
        .ok_or_else(|| ErpError::Validation(format!("{label} numeric overflow for '{part_id}'")))
}

fn deplete_stock(
    ledger: &StockLedger,
    source_key: &StockKey,
    part_cfg: &PartValuationConfig,
    qty_base: Decimal,
    func_ccy: Currency,
    consume_reservation: bool,
    is_uom_converted: bool,
) -> ErpResult<DepletionOutcome> {
    let pos = ledger.position(source_key).ok_or_else(|| {
        ErpError::Validation(format!(
            "insufficient stock for part '{}' in {:?} at {}/{}: on_hand=0, requested={}",
            source_key.part_id,
            source_key.bucket,
            source_key.plant,
            source_key.storage_location,
            qty_base
        ))
    })?;

    // Apply explicit UoM conversion dust-drain tolerance (1e-12 base units) when depleting
    // within 1 ULP / conversion rounding drift of on_hand so 28-digit Decimal division drift
    // neither blocks issuing physically owned stock nor leaves un-drainable dust behind.
    let allow_uom_dust = is_uom_converted || pos.on_hand.scale() > 12;
    let qty_base = if allow_uom_dust
        && pos.on_hand > Decimal::ZERO
        && qty_base > Decimal::ZERO
        && (pos.on_hand - qty_base).abs() <= UOM_DUST_TOLERANCE
    {
        pos.on_hand
    } else {
        qty_base
    };

    if pos.on_hand < qty_base {
        return Err(ErpError::Validation(format!(
            "insufficient stock for part '{}' in {:?} at {}/{}: on_hand={}, requested={}",
            source_key.part_id,
            source_key.bucket,
            source_key.plant,
            source_key.storage_location,
            pos.on_hand,
            qty_base
        )));
    }

    let mut reservation_deltas = Vec::new();
    if consume_reservation {
        let res_consume = if (is_uom_converted || pos.reserved.scale() > 12)
            && pos.reserved > Decimal::ZERO
            && (pos.reserved - qty_base).abs() <= UOM_DUST_TOLERANCE
        {
            pos.reserved
        } else {
            qty_base
        };
        let scale = pos
            .on_hand
            .normalize()
            .scale()
            .max(pos.reserved.normalize().scale())
            .max(res_consume.normalize().scale());
        let next = bomcad_erp_kernel::reservation::fulfill_reserved(
            dec_to_u128(pos.on_hand, scale, "fulfill on_hand", source_key.part_id.as_str())?,
            dec_to_u128(pos.reserved, scale, "fulfill reserved", source_key.part_id.as_str())?,
            dec_to_u128(res_consume, scale, "fulfill qty", source_key.part_id.as_str())?,
        )
        .map_err(|_| {
            ErpError::Validation(format!(
                "insufficient reserved stock for part '{}': reserved={}, requested={}",
                source_key.part_id, pos.reserved, qty_base
            ))
        })?;
        debug_assert!(next.reserved() <= next.on_hand());
        reservation_deltas.push(ReservationDelta {
            stock_key: source_key.clone(),
            reserved_delta: -res_consume,
            base_unit: pos.base_unit,
            currency: func_ccy,
            inventory_class: pos.inventory_class,
            valuation_method: pos.valuation_method,
        });
    } else if source_key.bucket.can_reserve() {
        let avail = pos.verified_available()?;
        let within_dust = allow_uom_dust && (avail - qty_base).abs() <= UOM_DUST_TOLERANCE;
        if !within_dust {
            let scale = pos
                .on_hand
                .normalize()
                .scale()
                .max(pos.reserved.normalize().scale())
                .max(qty_base.normalize().scale());
            let next = bomcad_erp_kernel::reservation::issue_unreserved(
                dec_to_u128(pos.on_hand, scale, "issue on_hand", source_key.part_id.as_str())?,
                dec_to_u128(pos.reserved, scale, "issue reserved", source_key.part_id.as_str())?,
                dec_to_u128(qty_base, scale, "issue qty", source_key.part_id.as_str())?,
            )
            .map_err(|_| {
                ErpError::Validation(format!(
                    "insufficient available stock for part '{}' in {:?} at {}/{}: available={} (on_hand={}, reserved={}), requested={}",
                    source_key.part_id,
                    source_key.bucket,
                    source_key.plant,
                    source_key.storage_location,
                    avail,
                    pos.on_hand,
                    pos.reserved,
                    qty_base
                ))
            })?;
            debug_assert!(next.reserved() <= next.on_hand());
        }
    }

    let dp = func_ccy.minor_units();
    let mut layer_deltas = Vec::new();
    let mut consumed_slices = Vec::new();
    let total_value;

    match pos.valuation_method {
        ValuationMethod::Fifo => {
            use bomcad_erp_kernel::fifo::{FifoError, FifoLayer, deplete};

            let active_layers: Vec<_> = pos
                .layers
                .iter()
                .filter(|l| l.remaining_qty > Decimal::ZERO)
                .collect();
            let qty_scale = active_layers
                .iter()
                .map(|l| l.remaining_qty.normalize().scale())
                .fold(qty_base.normalize().scale(), u32::max);
            let val_scale = active_layers
                .iter()
                .map(|l| l.remaining_value.normalize().scale())
                .fold(dp, u32::max);
            let u128_to_dec = |units: u128, scale: u32, label: &str| -> ErpResult<Decimal> {
                let m = i128::try_from(units).map_err(|_| {
                    ErpError::Validation(format!("{label} numeric overflow for '{}'", source_key.part_id))
                })?;
                Decimal::try_from_i128_with_scale(m, scale)
                    .map(|d| d.normalize())
                    .map_err(|e| ErpError::Validation(format!("{label} decimal overflow: {e}")))
            };

            let req_u = dec_to_u128(qty_base, qty_scale, "FIFO request quantity", source_key.part_id.as_str())?;
            let mut kernel_layers = Vec::with_capacity(active_layers.len());
            for layer in &active_layers {
                kernel_layers.push(FifoLayer {
                    qty: dec_to_u128(layer.remaining_qty, qty_scale, "FIFO layer quantity", source_key.part_id.as_str())?,
                    value: dec_to_u128(layer.remaining_value, val_scale, "FIFO layer value", source_key.part_id.as_str())?,
                });
            }

            let depletion = deplete(&kernel_layers, req_u).map_err(|err| match err {
                FifoError::ZeroQuantity => ErpError::Validation(format!(
                    "FIFO issue quantity must be positive for part '{}'",
                    source_key.part_id
                )),
                FifoError::InvalidLayer { index } => ErpError::Validation(format!(
                    "FIFO layer {index} has zero quantity with residual value for part '{}'",
                    source_key.part_id
                )),
                FifoError::InsufficientStock { shortfall } => ErpError::Validation(format!(
                    "FIFO layer quantity mismatch for part '{}': shortfall={}",
                    source_key.part_id,
                    u128_to_dec(shortfall, qty_scale, "FIFO shortfall")
                        .map(|d| d.to_string())
                        .unwrap_or_else(|_| shortfall.to_string())
                )),
                FifoError::ArithmeticOverflow => ErpError::Validation(format!(
                    "FIFO depletion numeric overflow for part '{}'",
                    source_key.part_id
                )),
            })?;

            debug_assert_eq!(depletion.total_qty(), req_u);
            total_value = u128_to_dec(depletion.total_value(), val_scale, "FIFO total value")?;
            for slice in depletion.into_slices() {
                if slice.taken_qty == 0 {
                    continue;
                }
                let layer = active_layers[slice.layer_index];
                let take = u128_to_dec(slice.taken_qty, qty_scale, "FIFO taken qty")?;
                let taken_val = u128_to_dec(slice.taken_value, val_scale, "FIFO taken value")?;
                layer_deltas.push(LayerDelta {
                    stock_key: source_key.clone(),
                    layer_id: layer.layer_id.clone(),
                    received_at: layer.received_at,
                    source_event_id: layer.source_event_id,
                    unit_cost: layer.unit_cost,
                    qty_delta: -take,
                    value_delta: -taken_val,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: layer.inventory_class.unwrap_or(pos.inventory_class),
                    valuation_method: pos.valuation_method,
                });
                consumed_slices.push((layer.clone(), take, taken_val));
            }
        }
        ValuationMethod::MovingAverage | ValuationMethod::StandardCost { .. } => {
            let pos_val = pos.total_value();
            let target_val = match pos.valuation_method {
                ValuationMethod::MovingAverage => {
                    if qty_base == pos.on_hand {
                        pos_val
                    } else {
                        let numer = checked_mul_dec(
                            pos_val,
                            qty_base,
                            "moving-average depletion numerator",
                        )?;
                        let ratio = checked_div_dec(
                            numer,
                            pos.on_hand,
                            "moving-average depletion ratio",
                        )?;
                        round_money(ratio, dp).min(pos_val)
                    }
                }
                ValuationMethod::StandardCost { standard_unit_cost } => {
                    if qty_base == pos.on_hand {
                        pos_val
                    } else {
                        let scaled = checked_mul_dec(
                            qty_base,
                            standard_unit_cost,
                            "standard-cost depletion value",
                        )?;
                        round_money(scaled, dp).min(pos_val)
                    }
                }
                ValuationMethod::Fifo => unreachable!(),
            };
            total_value = target_val;

            // Deplete sequentially across all positive layers without driving any layer negative.
            let mut remaining_qty = qty_base;
            let mut remaining_val = target_val;
            let positive_layers: Vec<&CostLayer> = pos
                .layers
                .iter()
                .filter(|l| l.remaining_qty > Decimal::ZERO)
                .collect();
            if positive_layers.is_empty() {
                return Err(ErpError::Validation(format!(
                    "missing {:?} valuation layer for part '{}'",
                    pos.valuation_method, source_key.part_id
                )));
            }

            for layer in positive_layers {
                if remaining_qty.is_zero() {
                    break;
                }
                let take_qty = remaining_qty.min(layer.remaining_qty);
                let is_last = take_qty == remaining_qty;
                let take_val = if qty_base == pos.on_hand {
                    layer.remaining_value
                } else if is_last {
                    remaining_val
                } else {
                    let numer = checked_mul_dec(
                        target_val,
                        take_qty,
                        "layer proportional depletion numerator",
                    )?;
                    let ratio = checked_div_dec(
                        numer,
                        qty_base,
                        "layer proportional depletion ratio",
                    )?;
                    round_money(ratio, dp).min(remaining_val)
                };
                let delta_unit_cost = match pos.valuation_method {
                    ValuationMethod::StandardCost { standard_unit_cost } => standard_unit_cost,
                    _ => layer.unit_cost,
                };
                layer_deltas.push(LayerDelta {
                    stock_key: source_key.clone(),
                    layer_id: layer.layer_id.clone(),
                    received_at: layer.received_at,
                    source_event_id: layer.source_event_id,
                    unit_cost: delta_unit_cost,
                    qty_delta: -take_qty,
                    value_delta: -take_val,
                    currency: func_ccy,
                    base_unit: part_cfg.base_unit,
                    inventory_class: layer.inventory_class.unwrap_or(pos.inventory_class),
                    valuation_method: pos.valuation_method,
                });
                consumed_slices.push((layer.clone(), take_qty, take_val));
                remaining_qty =
                    checked_sub_dec(remaining_qty, take_qty, "layer depletion remaining qty")?;
                remaining_val =
                    checked_sub_dec(remaining_val, take_val, "layer depletion remaining value")?;
            }
            if !remaining_qty.is_zero() {
                return Err(ErpError::Validation(format!(
                    "layer quantity mismatch for part '{}': shortfall={remaining_qty}",
                    source_key.part_id
                )));
            }
        }
    }

    let mut credit_by_account: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for delta in &layer_deltas {
        let acct = source_key.bucket.inventory_account(delta.inventory_class);
        let slot = credit_by_account.entry(acct).or_insert(Decimal::ZERO);
        *slot = checked_add_dec(*slot, -delta.value_delta, "depletion credit_by_account")?;
    }

    Ok(DepletionOutcome {
        depleted_qty: qty_base,
        total_value,
        layer_deltas,
        reservation_deltas,
        consumed_slices,
        inventory_class: pos.inventory_class,
        credit_by_account,
    })
}

/// Verifies that reversing `payload` against `ledger` will not drive any stock balance,
/// reservation, available stock, or cost layer negative, nor duplicate an active serial number,
/// both at HEAD and across every posting date `>= reversal_date`.
fn validate_reversal_feasibility(
    ledger: &StockLedger,
    creation_history: &[&(EventEnvelope, StockEventPayload)],
    orig_event_id: EventId,
    payload: &StockEventPayload,
    reversal_date: NaiveDate,
) -> ErpResult<()> {
    let mut reversal_date_by_target: BTreeMap<EventId, NaiveDate> = BTreeMap::new();
    for (h_ev, h_payload) in ledger.stock_history() {
        if let Some(target) = h_ev.reverses {
            reversal_date_by_target
                .entry(target)
                .and_modify(|d| {
                    if h_payload.posting_date < *d {
                        *d = h_payload.posting_date;
                    }
                })
                .or_insert(h_payload.posting_date);
        }
    }

    if let Some(orig_idx) = creation_history
        .iter()
        .position(|(h_ev, _)| h_ev.id == orig_event_id)
    {
        let affected_keys: BTreeSet<&StockKey> =
            payload.layer_deltas.iter().map(|d| &d.stock_key).collect();
        if !affected_keys.is_empty() {
            let subsequent_ids: BTreeSet<EventId> = creation_history[orig_idx + 1..]
                .iter()
                .map(|(h_ev, _)| h_ev.id)
                .collect();
            for (h_ev, h_payload) in &creation_history[orig_idx + 1..] {
                // Only treat a subsequent movement as reversed if its reversal took effect on or
                // before `reversal_date`; a reversal strictly after `reversal_date` leaves an
                // active window that conflicts with this earlier-dated reversal.
                if reversal_date_by_target
                    .get(&h_ev.id)
                    .is_some_and(|&rdate| rdate <= reversal_date)
                {
                    continue;
                }
                if h_ev
                    .reverses
                    .is_some_and(|target| subsequent_ids.contains(&target))
                    && h_payload.posting_date <= reversal_date
                {
                    continue;
                }
                if h_payload.layer_deltas.is_empty() {
                    continue;
                }
                let touches_affected = h_payload
                    .layer_deltas
                    .iter()
                    .any(|d| affected_keys.contains(&d.stock_key));
                if !touches_affected {
                    continue;
                }
                if payload.movement_type == MovementType::StandardCostRevaluation {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse standard-cost revaluation (MR21) '{}' on {reversal_date}: affected position for part '{}' has subsequent movement '{}' ({:?}) not reversed on or before {reversal_date}; reverse subsequent movements on or before {reversal_date} first or post a new MR21 revaluation",
                        orig_event_id, payload.part_id, h_ev.id, h_payload.movement_type
                    )));
                }
                if h_payload.movement_type == MovementType::StandardCostRevaluation {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement '{}' for part '{}' on {reversal_date}: subsequent standard-cost revaluation (MR21) '{}' is not reversed on or before {reversal_date}; reverse the MR21 revaluation on or before {reversal_date} first",
                        orig_event_id, payload.part_id, h_ev.id
                    )));
                }
            }
        }
    }

    // Enforce valuation-method compatibility and pooled-layer (`MA:*`/`STD:*`) inventory-class
    // consistency for every restored positive `LayerDelta`, both at HEAD and across `>= reversal_date`.
    let mut restored_positive_deltas: Vec<&LayerDelta> = Vec::new();
    for d in &payload.layer_deltas {
        if -d.qty_delta > Decimal::ZERO {
            let restored_method = d.valuation_method;
            ensure_valuation_method_compatible(ledger, &payload.part_id, restored_method, true)?;
            if let Some(pos) = ledger.position(&d.stock_key)
                && let Some(existing) = pos.layers.iter().find(|l| l.layer_id == d.layer_id)
                && existing.inventory_class.unwrap_or(pos.inventory_class) != d.inventory_class
            {
                return Err(ErpError::Validation(format!(
                    "cannot reverse movement for part '{}': restored layer '{}' has inventory class {:?} which conflicts with active open layer inventory class {:?}",
                    d.stock_key.part_id,
                    d.layer_id,
                    d.inventory_class,
                    existing.inventory_class.unwrap_or(pos.inventory_class)
                )));
            }
            restored_positive_deltas.push(d);
        }
    }

    if !restored_positive_deltas.is_empty() {
        let mut part_history_by_date: BTreeMap<NaiveDate, Vec<&LayerDelta>> = BTreeMap::new();
        for (_h_ev, h_payload) in ledger.stock_history() {
            if h_payload.part_id != payload.part_id {
                continue;
            }
            for hd in &h_payload.layer_deltas {
                part_history_by_date
                    .entry(h_payload.posting_date)
                    .or_default()
                    .push(hd);
            }
        }
        part_history_by_date.entry(reversal_date).or_default();

        let mut active_layers: BTreeMap<
            (&StockKey, &str),
            (Decimal, ValuationMethod, InventoryClass),
        > = BTreeMap::new();
        for (date, deltas) in part_history_by_date {
            for hd in deltas {
                let entry = active_layers
                    .entry((&hd.stock_key, hd.layer_id.as_str()))
                    .or_insert((Decimal::ZERO, hd.valuation_method, hd.inventory_class));
                let was_zero = entry.0.is_zero();
                entry.0 = checked_add_dec(entry.0, hd.qty_delta, "part method timeline qty")?;
                entry.1 = hd.valuation_method;
                if was_zero && entry.0 > Decimal::ZERO {
                    entry.2 = hd.inventory_class;
                }
            }
            if date >= reversal_date {
                for rd in &restored_positive_deltas {
                    for ((k, lid), &(rq, r_method, r_class)) in &active_layers {
                        if rq <= Decimal::ZERO {
                            continue;
                        }
                        if std::mem::discriminant(&r_method)
                            != std::mem::discriminant(&rd.valuation_method)
                        {
                            return Err(ErpError::Validation(format!(
                                "cannot reverse movement for part '{}' on {reversal_date}: restored {:?} layer would mix with active {:?} stock as of {date}",
                                payload.part_id, rd.valuation_method, r_method
                            )));
                        }
                        if let (
                            ValuationMethod::StandardCost {
                                standard_unit_cost: existing_std,
                            },
                            ValuationMethod::StandardCost {
                                standard_unit_cost: restored_std,
                            },
                        ) = (r_method, rd.valuation_method)
                            && existing_std != restored_std
                        {
                            return Err(ErpError::Validation(format!(
                                "cannot reverse movement for part '{}' on {reversal_date}: restored standard cost {} conflicts with active standard cost {} as of {date}",
                                payload.part_id, restored_std, existing_std
                            )));
                        }
                        if *k == &rd.stock_key
                            && *lid == rd.layer_id.as_str()
                            && r_class != rd.inventory_class
                        {
                            return Err(ErpError::Validation(format!(
                                "cannot reverse movement for part '{}' on {reversal_date}: restored layer '{}' has inventory class {:?} which conflicts with active open layer inventory class {:?} as of {date}",
                                payload.part_id, rd.layer_id, rd.inventory_class, r_class
                            )));
                        }
                    }
                }
            }
        }
    }

    let mut layer_net: BTreeMap<(&StockKey, &str), (Decimal, Decimal)> = BTreeMap::new();
    let mut key_qty_net: BTreeMap<&StockKey, Decimal> = BTreeMap::new();
    let mut key_res_net: BTreeMap<&StockKey, Decimal> = BTreeMap::new();

    for d in &payload.layer_deltas {
        let entry = layer_net
            .entry((&d.stock_key, d.layer_id.as_str()))
            .or_insert((Decimal::ZERO, Decimal::ZERO));
        entry.0 -= d.qty_delta;
        entry.1 -= d.value_delta;
        *key_qty_net.entry(&d.stock_key).or_insert(Decimal::ZERO) -= d.qty_delta;
    }
    for r in &payload.reservation_deltas {
        *key_res_net.entry(&r.stock_key).or_insert(Decimal::ZERO) -= r.reserved_delta;
    }

    // Check layer-level non-negativity and exact zero-qty => zero-value at HEAD.
    for ((key, layer_id), (dq, dv)) in &layer_net {
        let (cur_q, cur_v) = ledger
            .position(key)
            .and_then(|p| p.layers.iter().find(|l| l.layer_id == *layer_id))
            .map(|l| (l.remaining_qty, l.remaining_value))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let new_q = cur_q + *dq;
        let new_v = cur_v + *dv;
        if new_q < Decimal::ZERO || new_v < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement for part '{}': cost layer '{}' has already been consumed (remaining_qty={}, remaining_value={})",
                key.part_id, layer_id, cur_q, cur_v
            )));
        }
        if new_q.is_zero() && !new_v.is_zero() {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement for part '{}': reversal would leave non-zero value ({}) at zero quantity",
                key.part_id, new_v
            )));
        }
    }

    // Check StockKey-level on-hand, reserved, available, and serial uniqueness at HEAD.
    let mut all_keys: BTreeSet<&StockKey> = BTreeSet::new();
    all_keys.extend(key_qty_net.keys().copied());
    all_keys.extend(key_res_net.keys().copied());

    for key in &all_keys {
        let cur_on_hand = ledger.on_hand(key);
        let cur_res = ledger.reserved(key);
        let new_on_hand = cur_on_hand + key_qty_net.get(key).copied().unwrap_or(Decimal::ZERO);
        let new_res = cur_res + key_res_net.get(key).copied().unwrap_or(Decimal::ZERO);
        if new_on_hand < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement for part '{}': would result in negative stock ({})",
                key.part_id, new_on_hand
            )));
        }
        if new_res < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement for part '{}': would result in negative reserved qty ({})",
                key.part_id, new_res
            )));
        }
        if new_on_hand < new_res {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement for part '{}': on_hand ({}) would fall below reserved ({})",
                key.part_id, new_on_hand, new_res
            )));
        }
    }

    let mut affected_serials: BTreeSet<&SerialNo> = BTreeSet::new();
    if let Some(sn) = &payload.serial_no {
        affected_serials.insert(sn);
    }
    for k in key_qty_net.keys() {
        if let Some(sn) = &k.serial_no {
            affected_serials.insert(sn);
        }
    }

    // Check serialized uniqueness across the company at HEAD after reversal.
    for sn in &affected_serials {
        let mut cur_total: Decimal = ledger
            .positions()
            .filter(|p| p.key.serial_no.as_ref() == Some(*sn))
            .map(|p| p.on_hand)
            .sum();
        for (k, dq) in &key_qty_net {
            if k.serial_no.as_ref() == Some(*sn) {
                cur_total += *dq;
            }
        }
        if cur_total > Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "cannot reverse movement: serial '{sn}' is already on hand elsewhere"
            )));
        }
    }

    // Simulate posting-date timelines across `ledger.stock_history()` for:
    // (1) `(StockKey, layer_id)` running `(qty, value)`,
    // (2) `StockKey` running `(on_hand, reserved)`, and
    // (3) company-wide `SerialNo` running total
    // so an earlier-dated reversal cannot drive intermediate period-end stock/GL negative or
    // duplicate an active serial before a later-dated downstream reversal restores HEAD.
    let mut layer_timelines: BTreeMap<(&StockKey, &str), BTreeMap<NaiveDate, (Decimal, Decimal)>> =
        BTreeMap::new();
    let mut key_timelines: BTreeMap<&StockKey, BTreeMap<NaiveDate, (Decimal, Decimal)>> =
        BTreeMap::new();
    let mut serial_timelines: BTreeMap<&SerialNo, BTreeMap<NaiveDate, Decimal>> = BTreeMap::new();

    for (_h_ev, h_payload) in ledger.stock_history() {
        let h_date = h_payload.posting_date;
        for d in &h_payload.layer_deltas {
            if let Some(((k, lid), _)) = layer_net.get_key_value(&(&d.stock_key, d.layer_id.as_str()))
            {
                let e = layer_timelines
                    .entry((*k, *lid))
                    .or_default()
                    .entry(h_date)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                e.0 = checked_add_dec(e.0, d.qty_delta, "layer timeline qty")?;
                e.1 = checked_add_dec(e.1, d.value_delta, "layer timeline value")?;
            }
            if let Some(&k) = all_keys.get(&d.stock_key) {
                let e = key_timelines
                    .entry(k)
                    .or_default()
                    .entry(h_date)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                e.0 = checked_add_dec(e.0, d.qty_delta, "stock timeline on_hand")?;
            }
            if let Some(sn) = d.stock_key.serial_no.as_ref()
                && let Some(&sn_ref) = affected_serials.get(sn)
            {
                let e = serial_timelines
                    .entry(sn_ref)
                    .or_default()
                    .entry(h_date)
                    .or_insert(Decimal::ZERO);
                *e = checked_add_dec(*e, d.qty_delta, "serial timeline qty")?;
            }
        }
        for r in &h_payload.reservation_deltas {
            if let Some(&k) = all_keys.get(&r.stock_key) {
                let e = key_timelines
                    .entry(k)
                    .or_default()
                    .entry(h_date)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                e.1 = checked_add_dec(e.1, r.reserved_delta, "stock timeline reserved")?;
            }
        }
    }

    for (&(k, lid), &(dq, dv)) in &layer_net {
        let e = layer_timelines
            .entry((k, lid))
            .or_default()
            .entry(reversal_date)
            .or_insert((Decimal::ZERO, Decimal::ZERO));
        e.0 = checked_add_dec(e.0, dq, "layer timeline reversal qty")?;
        e.1 = checked_add_dec(e.1, dv, "layer timeline reversal value")?;
    }
    for (&k, &dq) in &key_qty_net {
        let e = key_timelines
            .entry(k)
            .or_default()
            .entry(reversal_date)
            .or_insert((Decimal::ZERO, Decimal::ZERO));
        e.0 = checked_add_dec(e.0, dq, "stock timeline reversal on_hand")?;
        if let Some(sn) = k.serial_no.as_ref()
            && let Some(&sn_ref) = affected_serials.get(sn)
        {
            let se = serial_timelines
                .entry(sn_ref)
                .or_default()
                .entry(reversal_date)
                .or_insert(Decimal::ZERO);
            *se = checked_add_dec(*se, dq, "serial timeline reversal qty")?;
        }
    }
    for (&k, &dr) in &key_res_net {
        let e = key_timelines
            .entry(k)
            .or_default()
            .entry(reversal_date)
            .or_insert((Decimal::ZERO, Decimal::ZERO));
        e.1 = checked_add_dec(e.1, dr, "stock timeline reversal reserved")?;
    }

    for ((key, layer_id), timeline) in layer_timelines {
        let mut running_q = Decimal::ZERO;
        let mut running_v = Decimal::ZERO;
        for (date, (dq, dv)) in timeline {
            running_q = checked_add_dec(running_q, dq, "layer running qty")?;
            running_v = checked_add_dec(running_v, dv, "layer running value")?;
            if date >= reversal_date {
                if running_q < Decimal::ZERO || running_v < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement for part '{}' on {reversal_date}: cost layer '{layer_id}' would become negative (qty={running_q}, value={running_v}) as of {date}; reverse downstream consumptions on or before {reversal_date} first",
                        key.part_id
                    )));
                }
                if running_q.is_zero() && !running_v.is_zero() {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement for part '{}' on {reversal_date}: cost layer '{layer_id}' would leave non-zero value ({running_v}) at zero quantity as of {date}",
                        key.part_id
                    )));
                }
            }
        }
    }

    for (key, timeline) in key_timelines {
        let mut running_oh = Decimal::ZERO;
        let mut running_res = Decimal::ZERO;
        for (date, (dq, dr)) in timeline {
            running_oh = checked_add_dec(running_oh, dq, "stock running on_hand")?;
            running_res = checked_add_dec(running_res, dr, "stock running reserved")?;
            if date >= reversal_date {
                if running_oh < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement for part '{}' on {reversal_date}: stock on_hand would become negative ({running_oh}) as of {date}",
                        key.part_id
                    )));
                }
                if running_res < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement for part '{}' on {reversal_date}: reserved stock would become negative ({running_res}) as of {date}",
                        key.part_id
                    )));
                }
                if running_oh < running_res {
                    return Err(ErpError::Validation(format!(
                        "cannot reverse movement for part '{}' on {reversal_date}: on_hand ({running_oh}) would fall below reserved ({running_res}) as of {date}",
                        key.part_id
                    )));
                }
            }
        }
    }

    for (sn, timeline) in serial_timelines {
        let mut running_sn = Decimal::ZERO;
        for (date, dq) in timeline {
            running_sn = checked_add_dec(running_sn, dq, "serial running qty")?;
            if date >= reversal_date && running_sn > Decimal::ONE {
                return Err(ErpError::Validation(format!(
                    "cannot reverse movement on {reversal_date}: serial '{sn}' would be on hand in multiple places (qty={running_sn}) as of {date}"
                )));
            }
        }
    }

    // Check WIP non-negativity (both cumulative and across the posting-date timeline) when
    // reversing a WIP-increasing movement (e.g. 261 GoodsIssueToOrder) so downstream 101-WO
    // receipts / WIP reliefs must be reversed first.
    if payload.wip_delta > Decimal::ZERO {
        let order_key = payload
            .order_id
            .as_deref()
            .unwrap_or(payload.reference.as_str());
        let cur_wip = ledger.wip_balance_for_order(order_key);
        let new_wip = cur_wip - payload.wip_delta;
        if new_wip < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot reverse {:?} movement for order '{}': would drive WIP balance negative ({}) (current WIP={}); reverse downstream order receipts/WIP reliefs first",
                payload.movement_type, order_key, new_wip, cur_wip
            )));
        }
        let mut wip_timeline: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        for (_h_ev, h_payload) in ledger.stock_history() {
            if h_payload.wip_delta.is_zero() {
                continue;
            }
            let h_order = h_payload
                .order_id
                .as_deref()
                .unwrap_or(h_payload.reference.as_str());
            if h_order == order_key {
                *wip_timeline
                    .entry(h_payload.posting_date)
                    .or_insert(Decimal::ZERO) += h_payload.wip_delta;
            }
        }
        *wip_timeline.entry(reversal_date).or_insert(Decimal::ZERO) -= payload.wip_delta;
        let mut running_wip = Decimal::ZERO;
        for (date, delta) in wip_timeline {
            running_wip += delta;
            if date >= reversal_date && running_wip < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "cannot reverse {:?} movement for order '{}' on {reversal_date}: WIP balance would become negative ({running_wip}) as of {date}; reverse downstream order receipts/WIP reliefs first",
                    payload.movement_type, order_key
                )));
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_receipt_journal_lines(
    inv_acct: &AccountCode,
    offset_acct: AccountCode,
    var_acct: AccountCode,
    rv: &ReceiptValuation,
    tx_ccy: Currency,
    func_ccy: Currency,
    method: ValuationMethod,
    wbs: &Option<WbsId>,
    cost_center: Option<&CostCenter>,
    partner: Option<&CompanyCode>,
    part_id: &PartId,
    lot_id: Option<&LotId>,
    inv_memo: &str,
    offset_memo: &str,
    var_memo: &str,
) -> Vec<JournalLine> {
    // Foreign-currency FIFO / MovingAverage: preserve both transaction currency and exact functional amount.
    if tx_ccy != func_ccy && !matches!(method, ValuationMethod::StandardCost { .. }) {
        let mut dr = JournalLine::debit(inv_acct.clone(), rv.actual_value_tx, tx_ccy, inv_memo)
            .with_wbs(wbs.clone())
            .with_partner(partner.cloned())
            .with_part(Some(part_id.clone()), lot_id.cloned());
        dr.functional_currency = func_ccy;
        dr.functional_debit = rv.inv_value_func;

        let mut cr = JournalLine::credit(offset_acct, rv.actual_value_tx, tx_ccy, offset_memo)
            .with_wbs(wbs.clone())
            .with_partner(partner.cloned())
            .with_part(Some(part_id.clone()), lot_id.cloned());
        cr.functional_currency = func_ccy;
        cr.functional_credit = rv.actual_value_func;

        return vec![dr, cr];
    }

    // Functional-currency posting (same currency or StandardCost with PPV / Mfg Variance).
    let mut lines = Vec::new();
    if !rv.inv_value_func.is_zero() {
        lines.push(
            JournalLine::debit(inv_acct.clone(), rv.inv_value_func, func_ccy, inv_memo)
                .with_wbs(wbs.clone())
                .with_partner(partner.cloned())
                .with_part(Some(part_id.clone()), lot_id.cloned()),
        );
    }
    if rv.variance_func > Decimal::ZERO {
        let mut l = JournalLine::debit(var_acct, rv.variance_func, func_ccy, var_memo)
            .with_wbs(wbs.clone())
            .with_partner(partner.cloned())
            .with_part(Some(part_id.clone()), lot_id.cloned());
        l.cost_center = cost_center.cloned();
        lines.push(l);
    } else if rv.variance_func < Decimal::ZERO {
        let mut l = JournalLine::credit(var_acct, -rv.variance_func, func_ccy, var_memo)
            .with_wbs(wbs.clone())
            .with_partner(partner.cloned())
            .with_part(Some(part_id.clone()), lot_id.cloned());
        l.cost_center = cost_center.cloned();
        lines.push(l);
    }
    if !rv.actual_value_func.is_zero() {
        lines.push(
            JournalLine::credit(offset_acct.clone(), rv.actual_value_func, func_ccy, offset_memo)
                .with_wbs(wbs.clone())
                .with_partner(partner.cloned())
                .with_part(Some(part_id.clone()), lot_id.cloned()),
        );
    }

    if lines.is_empty() {
        // Zero-cost receipt still emits a balanced 0.00 entry for full audit linkage.
        lines.push(
            JournalLine::debit(inv_acct.clone(), Decimal::ZERO, func_ccy, inv_memo)
                .with_wbs(wbs.clone())
                .with_partner(partner.cloned())
                .with_part(Some(part_id.clone()), lot_id.cloned()),
        );
        lines.push(
            JournalLine::credit(offset_acct, Decimal::ZERO, func_ccy, offset_memo)
                .with_wbs(wbs.clone())
                .with_partner(partner.cloned())
                .with_part(Some(part_id.clone()), lot_id.cloned()),
        );
    }

    lines
}

fn parse_sequential_voucher_seq(id: &str, year_prefix: &str) -> Option<u64> {
    let suffix = id.strip_prefix(year_prefix)?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u64>().ok()
}

fn max_voucher_seq_in_store(
    store: &dyn EventStore,
    extra_ledgers: &[&StockLedger],
    extra_ids: &[String],
    year_prefix: &str,
) -> ErpResult<u64> {
    let mut max_seq = 0u64;
    let journal_events = store.query(&EventFilter {
        aggregate_type: Some("journal".to_string()),
        ..Default::default()
    })?;
    for ev in &journal_events {
        if let Some(seq) = parse_sequential_voucher_seq(&ev.aggregate_id, year_prefix) {
            max_seq = max_seq.max(seq);
        }
        if let Some(id) = ev.payload.get("id").and_then(|v| v.as_str())
            && let Some(seq) = parse_sequential_voucher_seq(id, year_prefix)
        {
            max_seq = max_seq.max(seq);
        }
    }
    for ledger in extra_ledgers {
        for je in ledger.journal_entries() {
            if let Some(seq) = parse_sequential_voucher_seq(&je.id, year_prefix) {
                max_seq = max_seq.max(seq);
            }
        }
    }
    for id in extra_ids {
        if let Some(seq) = parse_sequential_voucher_seq(id, year_prefix) {
            max_seq = max_seq.max(seq);
        }
    }
    Ok(max_seq)
}

enum JournalNumbers<'a> {
    Next(&'a [String]),
    Batch(&'a mut JournalSequence),
}

struct JournalSequence {
    year_prefix: String,
    last: u64,
}

impl JournalSequence {
    fn new(
        store: &dyn EventStore,
        ledgers: &[&StockLedger],
        reserved: &[String],
        prefix: &str,
        date: NaiveDate,
    ) -> ErpResult<Self> {
        let year_prefix = format!("{prefix}-{}-", date.year());
        let last = max_voucher_seq_in_store(store, ledgers, reserved, &year_prefix)?;
        Ok(Self { year_prefix, last })
    }

    fn issue(&mut self) -> ErpResult<String> {
        self.last = self.last.checked_add(1).ok_or_else(|| {
            ErpError::Validation("The journal number range is full.".into())
        })?;
        Ok(format!("{}{:04}", self.year_prefix, self.last))
    }
}

fn next_sequential_journal_id(
    store: &dyn EventStore,
    extra_ledgers: &[&StockLedger],
    extra_ids: &[String],
    prefix: &str,
    posting_date: NaiveDate,
) -> ErpResult<String> {
    JournalSequence::new(store, extra_ledgers, extra_ids, prefix, posting_date)?.issue()
}

fn append_with_unique_journal_ids(
    store: &dyn EventStore,
    events: &mut [EventEnvelope],
    mut primary_je: Option<&mut JournalEntry>,
    prefix: &str,
    stock: (&str, u64),
) -> ErpResult<Vec<EventEnvelope>> {
    let journal_indices: Vec<usize> = events
        .iter()
        .enumerate()
        .filter_map(|(i, ev)| (ev.aggregate_type == "journal").then_some(i))
        .collect();
    const MAX_ATTEMPTS: usize = 128;
    for attempt in 0..MAX_ATTEMPTS {
        let mut expected = Vec::with_capacity(journal_indices.len() + 1);
        expected.push(("stock", stock.0, stock.1));
        for &idx in &journal_indices {
            expected.push(("journal", events[idx].aggregate_id.as_str(), 0));
        }
        let res = store.append_expected_all(&expected, events);
        match res {
            Ok(appended) => return Ok(appended),
            Err(ErpError::ConcurrencyConflict { aggregate, .. })
                if aggregate.starts_with("journal:") && attempt + 1 < MAX_ATTEMPTS =>
            {
                let mut reserved: Vec<String> = journal_indices
                    .iter()
                    .map(|&i| events[i].aggregate_id.clone())
                    .collect();
                for &idx in &journal_indices {
                    let old_id = events[idx].aggregate_id.clone();
                    let mut je: JournalEntry = serde_json::from_value(events[idx].payload.clone())?;
                    let new_id =
                        next_sequential_journal_id(store, &[], &reserved, prefix, je.posting_date)?;
                    reserved.push(new_id.clone());
                    je.id = new_id.clone();
                    events[idx].aggregate_id = new_id.clone();
                    events[idx].payload = serde_json::to_value(&je)?;
                    if let Some(target) = primary_je.as_mut()
                        && target.id == old_id
                    {
                        target.id = new_id;
                    }
                }
            }
            Err(err) => return Err(err),
        }
    }

    Err(ErpError::Storage(
        "exhausted voucher sequence retries for journal posting".into(),
    ))
}

fn make_journal_entry(
    id: String,
    company: &CompanyCode,
    posting_date: NaiveDate,
    reference: &str,
    source_event_id: EventId,
    actor_id: &str,
    lines: Vec<JournalLine>,
) -> JournalEntry {
    JournalEntry {
        id,
        company: company.clone(),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference: reference.to_string(),
        source_event_id: Some(source_event_id),
        reverses_entry_id: None,
        lines,
        posted_by: actor_id.to_string(),
    }
}

fn variance_fields(
    acct: &str,
    amount: Decimal,
    ccy: Currency,
) -> (Option<AccountCode>, Option<Decimal>, Option<(AccountCode, Money)>) {
    if amount.is_zero() {
        (None, None, None)
    } else {
        let code = AccountCode::from(acct);
        (Some(code.clone()), Some(amount), Some((code, Money::new(amount, ccy))))
    }
}

fn checked_mul_dec(a: Decimal, b: Decimal, ctx: &str) -> ErpResult<Decimal> {
    a.checked_mul(b)
        .ok_or_else(|| ErpError::Validation(format!("{ctx}: numeric overflow ({a} * {b})")))
}

fn checked_div_dec(a: Decimal, b: Decimal, ctx: &str) -> ErpResult<Decimal> {
    a.checked_div(b).ok_or_else(|| {
        ErpError::Validation(format!(
            "{ctx}: numeric overflow or division by zero ({a} / {b})"
        ))
    })
}

fn checked_add_dec(a: Decimal, b: Decimal, ctx: &str) -> ErpResult<Decimal> {
    a.checked_add(b)
        .ok_or_else(|| ErpError::Validation(format!("{ctx}: numeric overflow ({a} + {b})")))
}

fn checked_sub_dec(a: Decimal, b: Decimal, ctx: &str) -> ErpResult<Decimal> {
    a.checked_sub(b)
        .ok_or_else(|| ErpError::Validation(format!("{ctx}: numeric overflow ({a} - {b})")))
}

#[cfg(test)]
mod special_stock_tests {
    use super::*;
    use bomcad_erp_core::{InMemoryEventStore, Unit};

    #[test]
    fn sap_special_stock_buckets_serde_isolation_and_zero_cost_consignment() {
        let e_bucket = StockBucket::SalesOrderEStock {
            sales_order_id: "0000501887".to_string(),
        };
        let k_bucket = StockBucket::VendorConsignmentKStock {
            vendor_id: "0000100042".to_string(),
        };
        let ret_bucket = StockBucket::CustomerReturns;

        for b in [&e_bucket, &k_bucket, &ret_bucket] {
            assert!(!b.is_general_available());
            assert!(!b.can_issue_or_deliver());
            assert!(!b.can_reserve());
            let encoded = serde_json::to_string(b).unwrap();
            let decoded: StockBucket = serde_json::from_str(&encoded).unwrap();
            assert_eq!(&decoded, b);
        }
        assert_eq!(e_bucket.to_string(), "sales_order_e:0000501887");
        assert_eq!(k_bucket.to_string(), "vendor_consignment_k:0000100042");
        assert_eq!(ret_bucket.to_string(), "customer_returns");

        // Standard-cost part receives 100 EA into VendorConsignmentKStock at $0.00 GL value:
        // must succeed with zero journal entry, zero GL balance, zero available, and reconciled=true!
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("test-admin");
        let company = CompanyCode::from("2000");
        let plant = PlantId::from("2010");
        let part = PartId::from("BK-SEAL-CONS");
        let date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let policy = LedgerPolicy::new(Currency::EUR).with_part(PartValuationConfig::new(
            part.clone(),
            Unit::Ea,
            ValuationMethod::StandardCost {
                standard_unit_cost: Decimal::from(25),
            },
            InventoryClass::Raw,
            Currency::EUR,
        ));

        let mut cons_req = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            "0001",
            part.clone(),
            Qty::each(100),
            Decimal::ZERO,
            date,
            "PO-CONS-101K",
        );
        cons_req.bucket = k_bucket.clone();
        let cons_res = LedgerService::post_movement(&store, &actor, &policy, cons_req).unwrap();
        assert!(cons_res.journal_entry.is_none());
        assert_eq!(cons_res.total_value.amount, Decimal::ZERO);

        // Non-zero unit cost into VendorConsignmentKStock MUST be rejected.
        let mut bad_cons = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            "0001",
            part.clone(),
            Qty::each(10),
            Decimal::from(25),
            date,
            "PO-CONS-BAD",
        );
        bad_cons.bucket = k_bucket.clone();
        assert!(LedgerService::post_movement(&store, &actor, &policy, bad_cons).is_err());

        // Normal unrestricted receipt of 10 EA at EUR 25 + MTO E-stock receipt of 5 EA at EUR 25.
        LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                "0001",
                part.clone(),
                Qty::each(10),
                Decimal::from(25),
                date,
                "PO-OWN-101",
            ),
        )
        .unwrap();

        let mut e_req = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            "0001",
            part.clone(),
            Qty::each(5),
            Decimal::from(25),
            date,
            "PO-MTO-101E",
        );
        e_req.bucket = e_bucket.clone();
        LedgerService::post_movement(&store, &actor, &policy, e_req).unwrap();

        // StorageTransfer from consignment K-stock or E-stock MUST be rejected.
        let mut bad_xfer = MovementRequest::storage_transfer(
            company.clone(),
            plant.clone(),
            "0001",
            "0002",
            part.clone(),
            Qty::each(5),
            date,
            "XFER-BAD",
        );
        bad_xfer.bucket = k_bucket;
        assert!(LedgerService::post_movement(&store, &actor, &policy, bad_xfer).is_err());

        let ledger = StockLedger::project(&store, &company).unwrap();
        let summary = ledger.part_summary(&part);
        assert_eq!(summary.unrestricted, Decimal::from(10));
        assert_eq!(summary.available, Decimal::from(10));
        assert_eq!(summary.sales_order_e_stock, Decimal::from(5));
        assert_eq!(summary.vendor_consignment_k_stock, Decimal::from(100));
        assert_eq!(summary.customer_returns, Decimal::ZERO);
        // Owned inventory value = (10 + 5) * 25 = 375 EUR; consignment 100 EA = 0 EUR!
        assert_eq!(summary.total_value, Decimal::from(375));
        assert_eq!(
            ledger.weighted_average_cost(&plant, &part),
            Some(Decimal::from(25))
        );

        let recon = ledger.reconcile();
        assert!(recon.is_reconciled, "reconcile failed: {recon:?}");
        assert_eq!(recon.subledger_stock_value, Decimal::from(375));
        assert_eq!(recon.gl_inventory_total, Decimal::from(375));
        assert_eq!(recon.difference, Decimal::ZERO);
    }

    #[test]
    fn a_supply_pickup_expenses_the_stock_without_creating_work_in_progress() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("Kit");
        let policy = LedgerPolicy::new(Currency::USD);
        let today = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let receipt = MovementRequest::goods_receipt_po(
            "US01", "P100", "A-4", "PACK", Qty::each(17), Decimal::new(825, 2), today, "Receipt",
        );
        LedgerService::post_movement(&store, &actor, &policy, receipt).unwrap();
        let mut pickup = MovementRequest::goods_issue_to_order(
            "US01", "P100", "A-4", "PACK", Qty::each(10), today, "Maintenance crew",
        );
        pickup.order_id = None;
        assert!(LedgerService::post_movement(&store, &actor, &policy, pickup.clone()).is_err());
        pickup.movement_type = MovementType::InternalUse;
        let posted = LedgerService::post_movement(&store, &actor, &policy, pickup).unwrap();
        let lines = posted.journal_entry.unwrap().lines;
        assert!(lines.iter().any(|line| line.account.as_str() == accounts::OFFICE_SHOP_SUPPLIES
            && line.debit == Decimal::new(8250, 2)));
        assert!(!lines.iter().any(|line| line.account.as_str() == accounts::INVENTORY_WIP));
        LedgerService::reverse_movement(&store, &actor, posted.stock_event_id, "Return to shelf", today).unwrap();
    }

    #[test]
    fn stock_movements_emit_sequential_voucher_ids_and_clean_reversals() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("test-admin");
        let company = CompanyCode::from("US01");
        let plant = PlantId::from("P100");
        let part = PartId::from("SPOOL-01");
        let policy = LedgerPolicy::new(Currency::USD);
        let d1 = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        let d4 = NaiveDate::from_ymd_opt(2026, 6, 17).unwrap();

        let gr = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                "RAW",
                part.clone(),
                Qty::each(20),
                Decimal::from(50),
                d1,
                "PO-1001",
            ),
        )
        .unwrap();
        assert_eq!(gr.journal_entry.as_ref().unwrap().id, "JE-2026-0001");
        assert_eq!(gr.journal_events[0].aggregate_id, "JE-2026-0001");

        let qrn = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::move_to_quarantine(
                company.clone(),
                plant.clone(),
                "RAW",
                part.clone(),
                Qty::each(5),
                d2,
                "NCR-2026-0001",
            ),
        )
        .unwrap();
        assert_eq!(qrn.journal_entry.as_ref().unwrap().id, "JE-2026-0002");
        assert_eq!(qrn.journal_events[0].aggregate_id, "JE-2026-0002");

        let rel = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::release_from_quarantine(
                company.clone(),
                plant.clone(),
                "RAW",
                part.clone(),
                Qty::each(3),
                d3,
                "NCR-2026-0001",
            ),
        )
        .unwrap();
        assert_eq!(rel.journal_entry.as_ref().unwrap().id, "JE-2026-0003");

        let rev = LedgerService::reverse_movement(
            &store,
            &actor,
            rel.stock_event_id,
            "reopen quarantine",
            d4,
        )
        .unwrap();
        assert_eq!(rev.journal_entry.as_ref().unwrap().id, "JE-REV-2026-0001");
        assert_eq!(rev.journal_events[0].aggregate_id, "JE-REV-2026-0001");
    }

    #[test]
    fn voucher_sequence_advances_past_existing_and_resets_per_year() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("test-admin");
        let company = CompanyCode::from("US01");
        let plant = PlantId::from("P100");
        let part = PartId::from("SPOOL-02");
        let policy = LedgerPolicy::new(Currency::USD);
        let d2026 = NaiveDate::from_ymd_opt(2026, 8, 10).unwrap();
        let d2027 = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();

        for (je_id, dt) in [
            ("JE-2026-0041", d2026),
            ("JE-2026-SALE", d2026),
            ("JE-01a2770b-4e8c-7f12-9b3a-5c6d7e8f9012", d2026),
            ("JE-2025-0099", NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()),
        ] {
            let je = JournalEntry {
                id: je_id.to_string(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "SEED".to_string(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, Decimal::from(10), Currency::USD, "dr"),
                    JournalLine::credit(
                        accounts::PRODUCT_REVENUE,
                        Decimal::from(10),
                        Currency::USD,
                        "cr",
                    ),
                ],
                posted_by: actor.id.clone(),
            };
            let env = EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                actor.id.clone(),
                "test-seed",
                "journal",
                je.id.clone(),
                "journal.posted",
                serde_json::to_value(&je).unwrap(),
            );
            store.append(&[env]).unwrap();
        }

        let gr2026 = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                "RAW",
                part.clone(),
                Qty::each(4),
                Decimal::from(25),
                d2026,
                "PO-2026",
            ),
        )
        .unwrap();
        assert_eq!(gr2026.journal_entry.as_ref().unwrap().id, "JE-2026-0042");

        let gr2027 = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                company,
                plant,
                "RAW",
                part,
                Qty::each(4),
                Decimal::from(25),
                d2027,
                "PO-2027",
            ),
        )
        .unwrap();
        assert_eq!(gr2027.journal_entry.as_ref().unwrap().id, "JE-2027-0001");
    }

    #[test]
    fn count_commit_rejects_stock_added_after_preparation_without_posting_a_journal() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("stock-counter");
        let policy = LedgerPolicy::new(Currency::USD);
        let date = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let receipt = || {
            MovementRequest::goods_receipt_po(
                "US01",
                "P100",
                "A",
                "M8",
                Qty::each(5),
                Decimal::ONE,
                date,
                "RECEIPT",
            )
        };
        LedgerService::post_movement(&store, &actor, &policy, receipt()).unwrap();
        let count =
            MovementRequest::cycle_count("US01", "P100", "A", "M8", Qty::each(-1), date, "COUNT");
        let prepared =
            LedgerService::prepare_movement_with_ids(&store, &actor, &policy, count, None, None)
                .unwrap();
        LedgerService::post_movement(&store, &actor, &policy, receipt()).unwrap();
        let before = store.latest_seq().unwrap();
        let result = LedgerService::commit_movement(&store, prepared);
        assert!(matches!(
            result,
            Err(ErpError::ConcurrencyConflict { aggregate, .. }) if aggregate == "stock:M8"
        ));
        assert_eq!(store.latest_seq().unwrap(), before);
    }

    #[test]
    fn concurrent_stock_movements_allocate_distinct_sequential_vouchers() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let store = Arc::new(InMemoryEventStore::new());
        let policy = Arc::new(LedgerPolicy::new(Currency::USD));
        let actor = Arc::new(Actor::system_admin("concurrent-admin"));
        let threads = 8usize;
        let barrier = Arc::new(Barrier::new(threads));
        let date = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();

        let mut handles = Vec::with_capacity(threads);
        for t in 0..threads {
            let store = Arc::clone(&store);
            let policy = Arc::clone(&policy);
            let actor = Arc::clone(&actor);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let res = LedgerService::post_movement(
                    &*store,
                    &actor,
                    &policy,
                    MovementRequest::goods_receipt_po(
                        "US01",
                        "P100",
                        "RAW",
                        format!("CONC-PART-{t}"),
                        Qty::each(2),
                        Decimal::from(10),
                        date,
                        format!("PO-CONC-{t}"),
                    ),
                )
                .unwrap();
                res.journal_entry.unwrap().id
            }));
        }

        let mut ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        let expected: Vec<String> = (1..=threads).map(|n| format!("JE-2026-{n:04}")).collect();
        assert_eq!(ids, expected);
    }
}

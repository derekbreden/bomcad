use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    InvoiceKind, JournalEntry, JournalLine, LotId, PartId, PartyTaxInfo, PlantId, Qty, SerialNo,
    StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, accounts,
};
use bomcad_finance::{AgingBucket, ArReceiptRequest, SubledgerKind, SubledgerSettlementPosting};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockLedger,
    ValuationMethod,
};

use crate::accounts::{
    build_finance_engine, find_existing_journal, load_accounts_catalog, require_active_account,
    small_biz_accounts,
};
use crate::purchasing::company_party_info;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, DEFAULT_PLANT, DEFAULT_STORAGE_LOCATION, date_to_utc,
    de_decimal_flex, de_opt_decimal_flex, round_ccy,
};
use crate::vault::BooksWorkspace;

/// Recorded serialized hardware build linking component lot, revision, serials, and actual FIFO cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksBuildRecord {
    pub work_order_id: String,
    pub date: NaiveDate,
    pub component_part: PartId,
    pub component_lot: LotId,
    pub finished_part: PartId,
    pub revision: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_built: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub component_qty_per_unit: Decimal,
    pub serials: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_unit_cost: Decimal,
    pub issue_journal_id: String,
    pub receipt_journal_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordBuildRequest {
    pub work_order_id: String,
    pub date: NaiveDate,
    pub component_part: String,
    pub component_lot: String,
    #[serde(default)]
    pub finished_part: String,
    pub revision: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub units: Decimal,
    #[serde(default = "default_one", deserialize_with = "de_decimal_flex")]
    pub component_qty_per_unit: Decimal,
    pub serials: Vec<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_one() -> Decimal {
    Decimal::ONE
}

/// Stock position view surfaced in owner Books & Mac UI (100% derived from `StockLedger::project`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksStockPositionView {
    pub part_id: PartId,
    pub inventory_class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_value: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_unit_cost: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksStockReport {
    pub as_of: NaiveDate,
    pub positions: Vec<BooksStockPositionView>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_stock_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_wip_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_inventory_balance: Decimal,
    pub reconciles_to_gl: bool,
}

/// Customer shipment posting `601` COGS from serialized finished goods (or part qty).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksShipment {
    pub shipment_id: String,
    pub work_order_id: String,
    pub date: NaiveDate,
    pub finished_part: PartId,
    pub revision: String,
    pub component_part: PartId,
    pub component_lot: LotId,
    pub serials: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_shipped: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cogs: Decimal,
    pub journal_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShipGoodsRequest {
    pub shipment_id: String,
    pub work_order_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub units: Decimal,
    /// Optional explicit serial list; defaults to first `units` on-hand serials from `work_order_id`.
    #[serde(default)]
    pub serials: Vec<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Single line item on a customer estimate or invoice (supports both inventory items and services).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLineInput {
    #[serde(default)]
    pub part_id: String,
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub is_service: bool,
}

/// Customer estimate (non-posting until converted to an invoice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksEstimate {
    pub estimate_id: String,
    pub date: NaiveDate,
    pub valid_until: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    pub lines: Vec<InvoiceLineInput>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total: Decimal,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_invoice_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateEstimateRequest {
    pub estimate_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    pub customer_id: String,
    pub customer_name: String,
    pub lines: Vec<InvoiceLineInput>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub estimated_tax: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Customer invoice backed by canonical `bomcad-finance` AR subledger (`1200`) + Tax Payable (`2200`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksInvoice {
    pub invoice_id: String,
    pub date: NaiveDate,
    pub due_date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_id: Option<String>,
    pub revenue_account: AccountCode,
    pub lines: Vec<InvoiceLineInput>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    pub tax_note: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_amount: Decimal,
    pub status: String,
    pub days_past_due: i64,
    pub aging_bucket: AgingBucket,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_link_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInvoiceRequest {
    pub invoice_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    #[serde(default = "default_customer_id")]
    pub customer_id: String,
    #[serde(default = "default_customer_name")]
    pub customer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_id: Option<String>,
    /// Optional explicit revenue account (defaults to `4300` if all service lines, else `4000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    pub lines: Vec<InvoiceLineInput>,
    /// Explicit tax amount (e.g. illustrative tax from `pump-shop.json`).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub tax_note: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_customer_id() -> String {
    "CUST-001".to_string()
}

fn default_customer_name() -> String {
    "Customer".to_string()
}

/// Test-mode hosted payment link (explicitly marked sandbox — no live funds moved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentLinkRecord {
    pub link_id: String,
    pub invoice_id: String,
    pub mode: String,
    pub checkout_url: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: String,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentLinkRequest {
    pub invoice_id: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerPaymentRequest {
    pub payment_id: String,
    pub invoice_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    /// Deposit destination account (`1100` Checking for direct payment, or `1150` Processor Clearing).
    #[serde(default = "default_processor_clearing")]
    pub deposit_account: String,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_processor_clearing() -> String {
    small_biz_accounts::PROCESSOR_CLEARING.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerCreditRequest {
    pub credit_id: String,
    pub date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_to_invoice_id: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Individual charge or refund line inside a grouped processor settlement payout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorSettlementItem {
    pub item_id: String,
    /// `"charge"` or `"refund"`.
    pub kind: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    /// Optional linked invoice ID (if already booked to Processor Clearing via `record_customer_payment`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
    #[serde(default)]
    pub description: String,
}

/// Request to settle a single collection or a grouped storefront payout (charges + refunds + fees -> bank).
/// Strictly idempotent by `payout_id`: repeated webhook/payout notifications post `$0.00`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessorPayoutRequest {
    pub payout_id: String,
    pub date: NaiveDate,
    /// Bank account receiving the net deposit (defaults to `1100` Checking).
    #[serde(default = "default_checking")]
    pub bank_account: String,
    /// Processor clearing account (defaults to `1150`).
    #[serde(default = "default_processor_clearing")]
    pub processor_account: String,
    /// Fee expense account (defaults to `6200` Payment Processing Fees).
    #[serde(default = "default_fee_account")]
    pub fee_account: String,
    /// Mode 1 (already collected into `1150` via `record_customer_payment`): gross collected amount.
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub gross_collected: Option<Decimal>,
    /// Mode 2 (standalone storefront grouped settlement): charges and refunds settled together.
    #[serde(default)]
    pub items: Vec<ProcessorSettlementItem>,
    /// Optional revenue account for direct storefront charges not previously invoiced (defaults to `4000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_revenue_account: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub fee_amount: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub net_deposit: Decimal,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_checking() -> String {
    small_biz_accounts::CHECKING.to_string()
}

fn default_fee_account() -> String {
    small_biz_accounts::PROCESSOR_FEES.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorPayoutResult {
    pub payout_id: String,
    pub idempotent_replay: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_charges: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_refunds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fee_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_deposit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_processor_balance: Decimal,
    pub journal_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerInvoicesReport {
    pub as_of: NaiveDate,
    pub invoices: Vec<BooksInvoice>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_invoices: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_overdue_invoices: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_ar_balance: Decimal,
    pub reconciles_to_gl: bool,
}

/// Records a serialized hardware build using real `LedgerService` (`261` component lot issue +
/// `101-WO` serialized FG receipts). Idempotent by `work_order_id`.
pub fn record_build(ws: &BooksWorkspace, req: RecordBuildRequest) -> ErpResult<BooksBuildRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.builds.record")?;
    let wo_id = req.work_order_id.trim();
    if wo_id.is_empty() {
        return Err(ErpError::Validation("work_order_id must not be empty".into()));
    }
    if req.units <= Decimal::ZERO || req.component_qty_per_unit <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "build units and component_qty_per_unit must be positive".into(),
        ));
    }
    let units_usize: usize = req
        .units
        .normalize()
        .to_string()
        .parse()
        .map_err(|_| ErpError::Validation("serialized build units must be a positive integer".into()))?;
    if !req.serials.is_empty() && req.serials.len() != units_usize {
        return Err(ErpError::Validation(format!(
            "serial count ({}) must match build units ({units_usize})",
            req.serials.len()
        )));
    }
    let comp_part = PartId::new(req.component_part.trim());
    let comp_lot = LotId::new(req.component_lot.trim());
    let fg_part = if req.finished_part.trim().is_empty() {
        PartId::new(format!("{}-UNIT", comp_part.as_str()))
    } else {
        PartId::new(req.finished_part.trim())
    };
    let rev = if req.revision.trim().is_empty() {
        "R1".to_string()
    } else {
        req.revision.trim().to_string()
    };
    let serials: Vec<String> = if req.serials.is_empty() {
        (1..=units_usize).map(|i| format!("{wo_id}-{i:02}")).collect()
    } else {
        req.serials.iter().map(|s| s.trim().to_string()).collect()
    };
    if serials.iter().any(String::is_empty) {
        return Err(ErpError::Validation("each unit needs a serial number".into()));
    }
    if let Some(existing) = list_builds(ws)?.into_iter().find(|b| b.work_order_id == wo_id) {
        if existing.date == req.date
            && existing.component_part == comp_part
            && existing.component_lot == comp_lot
            && existing.finished_part == fg_part
            && existing.revision == rev
            && existing.units_built == req.units
            && existing.component_qty_per_unit == req.component_qty_per_unit
            && existing.serials == serials
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "work order '{wo_id}' already exists with different build details"
        )));
    }

    let policy = LedgerPolicy::new(ws.currency())
        .with_writer(BOOKS_WRITER_ID)
        .with_part(PartValuationConfig::new(
            comp_part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            ws.currency(),
        ))
        .with_part(PartValuationConfig::new(
            fg_part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            ws.currency(),
        ));

    // Step 1: Issue component lot into WIP (`261`: Dr 1310 WIP / Cr 1300 Raw Inventory).
    let total_comp_qty = req.units * req.component_qty_per_unit;
    let mut issue_req = MovementRequest::goods_issue_to_order(
        ws.company().clone(),
        PlantId::new(DEFAULT_PLANT),
        StorageLocation::new(DEFAULT_STORAGE_LOCATION),
        comp_part.clone(),
        Qty::new(total_comp_qty, Unit::Ea),
        req.date,
        wo_id,
    );
    issue_req.lot_id = Some(comp_lot.clone());
    let issue_res = LedgerService::post_movement(ws.store(), &actor, &policy, issue_req)?;
    let total_material_cost = issue_res.total_value.amount;
    let actual_unit_cost = round_ccy(total_material_cost / req.units, ws.currency());
    let issue_je_id = issue_res
        .journal_entry
        .as_ref()
        .map(|j| j.id.clone())
        .unwrap_or_default();

    // Step 2: Receive each serialized finished unit from WIP (`101-WO`: Dr 1320 FG / Cr 1310 WIP).
    let mut allocated = Decimal::ZERO;
    let mut receipt_je_ids = Vec::with_capacity(serials.len());
    for (idx, sn) in serials.iter().enumerate() {
        let unit_val = if idx + 1 == serials.len() {
            total_material_cost - allocated
        } else {
            actual_unit_cost
        };
        allocated += unit_val;
        let mut fg_req = MovementRequest::goods_receipt_from_order(
            ws.company().clone(),
            PlantId::new(DEFAULT_PLANT),
            StorageLocation::new(DEFAULT_STORAGE_LOCATION),
            fg_part.clone(),
            Qty::new(Decimal::ONE, Unit::Ea),
            unit_val,
            req.date,
            wo_id,
        );
        fg_req.lot_id = Some(comp_lot.clone());
        fg_req.serial_no = Some(SerialNo::new(sn.clone()));
        fg_req.reference = format!("{wo_id}:{sn}");
        let fg_res = LedgerService::post_movement(ws.store(), &actor, &policy, fg_req)?;
        if let Some(j) = fg_res.journal_entry {
            receipt_je_ids.push(j.id);
        }
    }

    let rec = BooksBuildRecord {
        work_order_id: wo_id.to_string(),
        date: req.date,
        component_part: comp_part,
        component_lot: comp_lot,
        finished_part: fg_part,
        revision: rev,
        units_built: req.units,
        component_qty_per_unit: req.component_qty_per_unit,
        serials,
        total_material_cost,
        actual_unit_cost,
        issue_journal_id: issue_je_id,
        receipt_journal_ids: receipt_je_ids,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        Some(PlantId::new(DEFAULT_PLANT)),
        &actor.id,
        BOOKS_WRITER_ID,
        "books_build",
        wo_id,
        "books.build_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

pub fn list_builds(ws: &BooksWorkspace) -> ErpResult<Vec<BooksBuildRecord>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_build".to_string()),
        event_type: Some("books.build_recorded".to_string()),
        ..Default::default()
    })?;
    let mut out = Vec::new();
    for ev in events {
        out.push(serde_json::from_value(ev.payload)?);
    }
    Ok(out)
}

/// Projects live stock positions and FIFO valuation from `bomcad-ledger`, reconciling against GL inventory.
pub fn list_stock(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<BooksStockReport> {
    let all_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        ..Default::default()
    })?;
    let filtered: Vec<_> = all_events
        .into_iter()
        .filter(|ev| ev.occurred_at.date_naive() <= as_of)
        .collect();
    let ledger = StockLedger::project_events(ws.company(), &filtered)?;
    let recon = ledger.reconcile();

    let mut positions = Vec::new();
    let mut total_units = Decimal::ZERO;
    for pos in ledger.non_zero_positions() {
        total_units += pos.on_hand;
        positions.push(BooksStockPositionView {
            part_id: pos.key.part_id.clone(),
            inventory_class: format!("{:?}", pos.inventory_class),
            lot_id: pos.key.lot_id.clone(),
            serial_no: pos.key.serial_no.clone(),
            on_hand: pos.on_hand,
            total_value: pos.total_value(),
            average_unit_cost: pos
                .average_unit_cost()
                .map(|c| crate::types::fmt_money_2(c)),
        });
    }

    Ok(BooksStockReport {
        as_of,
        positions,
        total_units,
        total_stock_value: ledger.total_stock_value(),
        total_wip_value: ledger.total_wip_value(),
        gl_inventory_balance: recon.gl_inventory_total,
        reconciles_to_gl: recon.is_reconciled,
    })
}

/// Ships serialized finished goods from a work order (`601`: Dr 5000 COGS / Cr 1320 FG).
/// Idempotent by `shipment_id`.
pub fn ship_goods(ws: &BooksWorkspace, req: ShipGoodsRequest) -> ErpResult<BooksShipment> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.shipments.record")?;
    let ship_id = req.shipment_id.trim();
    if ship_id.is_empty() {
        return Err(ErpError::Validation("shipment_id must not be empty".into()));
    }
    if let Some(existing) = list_shipments(ws)?
        .into_iter()
        .find(|s| s.shipment_id == ship_id)
    {
        if existing.work_order_id == req.work_order_id.trim()
            && existing.date == req.date
            && existing.units_shipped == req.units
            && (req.serials.is_empty()
                || existing.serials.iter().map(String::as_str).eq(req.serials.iter().map(|s| s.trim())))
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "shipment '{ship_id}' already exists with different delivery details"
        )));
    }

    let build = list_builds(ws)?
        .into_iter()
        .find(|b| b.work_order_id == req.work_order_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("work order '{}' not found", req.work_order_id))
        })?;

    if req.date < build.date {
        return Err(ErpError::Validation("shipment predates its build".into()));
    }
    let units_usize: usize = req
        .units
        .normalize()
        .to_string()
        .parse()
        .map_err(|_| ErpError::Validation("shipped units must be a positive integer".into()))?;
    if units_usize == 0 {
        return Err(ErpError::Validation("units must be positive".into()));
    }

    let ledger = StockLedger::project(ws.store(), ws.company())?;
    let serials_to_ship: Vec<String> = if !req.serials.is_empty() {
        if req.serials.len() != units_usize {
            return Err(ErpError::Validation(format!(
                "serial count ({}) must match shipped units ({units_usize})",
                req.serials.len()
            )));
        }
        let members: std::collections::BTreeSet<_> = build.serials.iter().map(String::as_str).collect();
        if let Some(sn) = req.serials.iter().map(|s| s.trim()).find(|s| !members.contains(s)) {
            return Err(ErpError::Validation(format!(
                "serial '{sn}' does not belong to work order '{}'", build.work_order_id
            )));
        }
        req.serials.iter().map(|s| s.trim().to_string()).collect()
    } else {
        let avail: Vec<String> = build
            .serials
            .iter()
            .filter(|sn| ledger.active_serial_position(&SerialNo::new((*sn).clone())).is_some())
            .take(units_usize)
            .cloned()
            .collect();
        if avail.len() < units_usize {
            return Err(ErpError::Validation(format!(
                "work order '{}' only has {} unshipped serials available (requested {})",
                build.work_order_id,
                avail.len(),
                units_usize
            )));
        }
        avail
    };

    let policy = LedgerPolicy::new(ws.currency())
        .with_writer(BOOKS_WRITER_ID)
        .with_part(PartValuationConfig::new(
            build.finished_part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            ws.currency(),
        ));

    let mut total_cogs = Decimal::ZERO;
    let mut je_ids = Vec::with_capacity(serials_to_ship.len());
    for sn in &serials_to_ship {
        let mut deliv = MovementRequest::sales_delivery(
            ws.company().clone(),
            PlantId::new(DEFAULT_PLANT),
            StorageLocation::new(DEFAULT_STORAGE_LOCATION),
            build.finished_part.clone(),
            Qty::new(Decimal::ONE, Unit::Ea),
            req.date,
            format!("{ship_id}:{sn}"),
        );
        deliv.lot_id = Some(build.component_lot.clone());
        deliv.serial_no = Some(SerialNo::new(sn.clone()));
        let res = LedgerService::post_movement(ws.store(), &actor, &policy, deliv)?;
        total_cogs += res.total_value.amount;
        if let Some(j) = res.journal_entry {
            je_ids.push(j.id);
        }
    }

    let ship = BooksShipment {
        shipment_id: ship_id.to_string(),
        work_order_id: build.work_order_id,
        date: req.date,
        finished_part: build.finished_part,
        revision: build.revision,
        component_part: build.component_part,
        component_lot: build.component_lot,
        serials: serials_to_ship,
        units_shipped: req.units,
        total_cogs,
        journal_entry_ids: je_ids,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        Some(PlantId::new(DEFAULT_PLANT)),
        &actor.id,
        BOOKS_WRITER_ID,
        "books_shipment",
        ship_id,
        "books.shipment_recorded",
        serde_json::to_value(&ship)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(ship)
}

pub fn list_shipments(ws: &BooksWorkspace) -> ErpResult<Vec<BooksShipment>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_shipment".to_string()),
        event_type: Some("books.shipment_recorded".to_string()),
        ..Default::default()
    })?;
    let mut out = Vec::new();
    for ev in events {
        out.push(serde_json::from_value(ev.payload)?);
    }
    Ok(out)
}

/// Creates a non-posting customer estimate supporting both inventory and service lines.
pub fn create_estimate(ws: &BooksWorkspace, req: CreateEstimateRequest) -> ErpResult<BooksEstimate> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.estimates.create")?;
    let est_id = req.estimate_id.trim();
    if est_id.is_empty() || req.lines.is_empty() {
        return Err(ErpError::Validation(
            "estimate_id and at least one line are required".into(),
        ));
    }
    if let Some(existing) = list_estimates(ws)?
        .into_iter()
        .find(|e| e.estimate_id == est_id)
    {
        return Ok(existing);
    }
    let ccy = ws.currency();
    let subtotal: Decimal = req
        .lines
        .iter()
        .map(|l| round_ccy(l.quantity * l.unit_price, ccy))
        .sum();
    let est_tax = round_ccy(req.estimated_tax.unwrap_or(Decimal::ZERO), ccy);
    let est = BooksEstimate {
        estimate_id: est_id.to_string(),
        date: req.date,
        valid_until: req
            .valid_until
            .unwrap_or_else(|| req.date + chrono::Duration::days(30)),
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        lines: req.lines,
        subtotal,
        estimated_tax: est_tax,
        total: subtotal + est_tax,
        status: "open".to_string(),
        converted_invoice_id: None,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_estimate",
        est_id,
        "books.estimate_created",
        serde_json::to_value(&est)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(est)
}

pub fn list_estimates(ws: &BooksWorkspace) -> ErpResult<Vec<BooksEstimate>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_estimate".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, BooksEstimate> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.estimate_created" => {
                let est: BooksEstimate = serde_json::from_value(ev.payload)?;
                map.insert(est.estimate_id.clone(), est);
            }
            "books.estimate_converted" => {
                if let (Some(est_id), Some(inv_id)) = (
                    ev.payload.get("estimate_id").and_then(|v| v.as_str()),
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                ) && let Some(est) = map.get_mut(est_id)
                {
                    est.status = "converted".to_string();
                    est.converted_invoice_id = Some(inv_id.to_string());
                }
            }
            _ => {}
        }
    }
    Ok(map.into_values().collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InvoiceMetaPayload {
    invoice_id: String,
    date: NaiveDate,
    due_date: NaiveDate,
    customer_id: String,
    customer_name: String,
    shipment_id: Option<String>,
    estimate_id: Option<String>,
    revenue_account: AccountCode,
    lines: Vec<InvoiceLineInput>,
    #[serde(with = "rust_decimal::serde::str")]
    subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    tax_amount: Decimal,
    tax_note: String,
    #[serde(with = "rust_decimal::serde::str")]
    grand_total: Decimal,
    journal_entry_id: String,
}

/// Posts a customer invoice into canonical `bomcad-finance` AR (`1200`), Revenue (`4000`/`4300`),
/// and Sales Tax Payable (`2200`). Supports inventory and non-inventory service lines. Idempotent by `invoice_id`.
pub fn create_customer_invoice(
    ws: &BooksWorkspace,
    mut req: CreateInvoiceRequest,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.create")?;
    let inv_id = req.invoice_id.trim();
    if inv_id.is_empty() || req.lines.is_empty() {
        return Err(ErpError::Validation(
            "invoice_id and at least one line are required".into(),
        ));
    }
    req.shipment_id = req.shipment_id.as_deref().map(str::trim)
        .filter(|id| !id.is_empty()).map(str::to_owned);
    let ccy = ws.currency();
    let catalog = load_accounts_catalog(ws)?;
    let all_service = req.lines.iter().all(|l| l.is_service);
    let rev_acct = match req.revenue_account.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => require_active_account(&catalog, c)?.code,
        None if all_service => AccountCode::from(small_biz_accounts::SERVICE_REVENUE),
        None => AccountCode::from(accounts::PRODUCT_REVENUE),
    };

    let mut tax_lines = Vec::with_capacity(req.lines.len());
    let mut subtotal = Decimal::ZERO;
    for (idx, l) in req.lines.iter().enumerate() {
        if l.quantity <= Decimal::ZERO || l.unit_price < Decimal::ZERO {
            return Err(ErpError::Validation(
                "invoice line quantity must be positive and unit_price non-negative".into(),
            ));
        }
        let lt = round_ccy(l.quantity * l.unit_price, ccy);
        subtotal += lt;
        tax_lines.push(TaxInvoiceLine {
            line_no: (idx + 1) as u32,
            part_id: PartId::new(l.part_id.trim()),
            description: l.description.trim().to_string(),
            quantity: l.quantity,
            unit: Unit::Ea,
            unit_price: round_ccy(l.unit_price, ccy),
            line_total: lt,
            commodity_code: None,
            tax_category: "TAXABLE".to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        });
    }
    let tax_amount = round_ccy(req.tax_amount.unwrap_or(Decimal::ZERO), ccy);
    if tax_amount < Decimal::ZERO {
        return Err(ErpError::Validation("tax_amount cannot be negative".into()));
    }
    let grand_total = subtotal + tax_amount;
    if grand_total <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "invoice grand_total must be positive".into(),
        ));
    }

    let due_date = req
        .due_date
        .unwrap_or_else(|| req.date + chrono::Duration::days(30));
    let tax_note = if req.tax_note.trim().is_empty() {
        if tax_amount > Decimal::ZERO {
            "Illustrative invoice tax amount (verify jurisdiction filing separately)".to_string()
        } else {
            "No sales tax charged".to_string()
        }
    } else {
        req.tax_note.trim().to_string()
    };

    let prior = list_customer_invoices(ws, NaiveDate::MAX)?.invoices;
    if let Some(existing) = prior.iter().find(|i| i.invoice_id == inv_id) {
        if existing.date == req.date
            && existing.due_date == due_date
            && existing.customer_id == req.customer_id.trim()
            && existing.customer_name == req.customer_name.trim()
            && existing.shipment_id == req.shipment_id
            && existing.estimate_id == req.estimate_id
            && existing.revenue_account == rev_acct
            && existing.lines == req.lines
            && existing.tax_amount == tax_amount
            && existing.tax_note == tax_note
        {
            return Ok(existing.clone());
        }
        return Err(ErpError::Validation(format!(
            "invoice '{inv_id}' already exists with different billing details"
        )));
    }
    if let Some(id) = req.shipment_id.as_deref() {
        let delivery = list_shipments(ws)?.into_iter().find(|s| s.shipment_id == id)
            .ok_or_else(|| ErpError::NotFound(format!("shipment '{id}' not found")))?;
        let mut quantity = Decimal::ZERO;
        for line in req.lines.iter().filter(|line| !line.is_service) {
            let part = delivery.finished_part.as_str();
            if !line.part_id.trim().is_empty() && line.part_id.trim() != part {
                return Err(ErpError::Validation(format!(
                    "shipment '{id}' contains '{part}', not '{}'", line.part_id
                )));
            }
            quantity += line.quantity;
        }
        let billed: Decimal = prior.iter()
            .filter(|invoice| invoice.shipment_id.as_deref() == Some(id))
            .flat_map(|invoice| &invoice.lines)
            .filter(|line| !line.is_service)
            .map(|line| line.quantity)
            .sum();
        if quantity.fract() != Decimal::ZERO || billed + quantity > delivery.units_shipped {
            return Err(ErpError::Validation(format!(
                "shipment '{id}' has {} units, {billed} already invoiced. Enter whole units within the remaining quantity.",
                delivery.units_shipped
            )));
        }
    }

    let tax_inv = TaxInvoice {
        invoice_id: inv_id.to_string(),
        company: ws.company().clone(),
        series: "INV".to_string(),
        folio: inv_id.to_string(),
        kind: InvoiceKind::Standard,
        issue_datetime: date_to_utc(req.date),
        due_date,
        currency: ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: company_party_info(ws),
        buyer: PartyTaxInfo {
            legal_name: req.customer_name.trim().to_string(),
            tax_id: req.customer_id.trim().to_string(),
            country_iso2: "US".to_string(),
            postal_code: String::new(),
            state: String::new(),
            city: String::new(),
            street: String::new(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "card_or_transfer".to_string(),
        buyer_reference: req.shipment_id.clone(),
        export_code: None,
        lines: tax_lines,
        subtotal,
        tax_total: tax_amount,
        withholding_total: Decimal::ZERO,
        grand_total,
        reference_po: None,
        reference_so: req.shipment_id.clone(),
        wbs_id: None,
        partner_company: None,
    };

    let engine = build_finance_engine(ws)?;
    let (posted, mut batch) = engine.prepare_ar_invoice(
        ws.store(),
        &actor,
        &tax_inv,
        ccy,
        Some(rev_acct.clone()),
    )?;

    let meta = InvoiceMetaPayload {
        invoice_id: inv_id.to_string(),
        date: req.date,
        due_date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: req.shipment_id.clone(),
        estimate_id: req.estimate_id.clone(),
        revenue_account: rev_acct.clone(),
        lines: req.lines.clone(),
        subtotal,
        tax_amount,
        tax_note: tax_note.clone(),
        grand_total,
        journal_entry_id: posted.journal.entry.id.clone(),
    };
    batch.push(
        EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_invoice",
            inv_id,
            "books.invoice_recorded",
            serde_json::to_value(&meta)?,
        )
        .with_occurred_at(date_to_utc(req.date)),
    );
    if let Some(ref est_id) = req.estimate_id {
        batch.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_estimate",
                est_id.trim(),
                "books.estimate_converted",
                serde_json::json!({ "estimate_id": est_id.trim(), "invoice_id": inv_id }),
            )
            .with_occurred_at(date_to_utc(req.date)),
        );
    }
    ws.store().append_expected_all(
        &[
            ("books_invoice", inv_id, 0),
            ("journal", &posted.journal.entry.id, 0),
        ],
        &batch,
    )?;

    Ok(BooksInvoice {
        invoice_id: inv_id.to_string(),
        date: req.date,
        due_date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: req.shipment_id,
        estimate_id: req.estimate_id,
        revenue_account: rev_acct,
        lines: req.lines,
        subtotal,
        tax_amount,
        tax_note,
        grand_total,
        open_amount: grand_total,
        status: "open".to_string(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        payment_link_url: None,
    })
}

/// Generates a local test-mode hosted checkout link record for an invoice (zero live funds).
pub fn create_payment_link(
    ws: &BooksWorkspace,
    req: PaymentLinkRequest,
) -> ErpResult<PaymentLinkRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payments.link")?;
    let inv = list_customer_invoices(ws, NaiveDate::MAX)?
        .invoices
        .into_iter()
        .find(|i| i.invoice_id == req.invoice_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("invoice '{}' not found", req.invoice_id)))?;
    let amt = inv.open_amount;
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "invoice '{}' has no outstanding balance", inv.invoice_id
        )));
    }
    let link_id = format!("plink_test_{}", inv.invoice_id);
    let rec = PaymentLinkRecord {
        link_id: link_id.clone(),
        invoice_id: inv.invoice_id.clone(),
        mode: "test_sandbox".to_string(),
        checkout_url: format!(
            "https://checkout.sandbox.local/bomcad/pay/{}?amount={}&ccy={}",
            inv.invoice_id,
            crate::types::fmt_money_2(amt),
            ws.currency()
        ),
        amount: amt,
        currency: ws.currency().to_string(),
        notice: "Local test-mode payment link only — connect a live payment processor API key before collecting real customer funds.".to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_payment_link",
        &link_id,
        "books.payment_link_created",
        serde_json::to_value(&rec)?,
    );
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Records full or partial customer payment against an invoice into Checking (`1100`) or
/// Processor Clearing (`1150`) via canonical `FinanceEngine::post_ar_receipt`. Idempotent by `payment_id`.
pub fn record_customer_payment(
    ws: &BooksWorkspace,
    req: RecordCustomerPaymentRequest,
) -> ErpResult<SubledgerSettlementPosting> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payments.collect")?;
    let pay_id = req.payment_id.trim();
    if pay_id.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let catalog = load_accounts_catalog(ws)?;
    let dest_acct = require_active_account(&catalog, &req.deposit_account)?;
    let je_id = format!("AR-REC-{pay_id}");
    let req_amt = round_ccy(req.amount, ws.currency());
    let inv_id_trim = req.invoice_id.trim();

    // Strict idempotency check: verify EVERY parameter matches original `ar.receipt_posted` event
    // and return the real original `subledger_event_id` & booked values; reject reuse on a different invoice/amount/date/account!
    if let Some(existing_je) = find_existing_journal(ws, &je_id)? {
        let ar_events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ar".to_string()),
            event_type: Some("ar.receipt_posted".to_string()),
            ..Default::default()
        })?;
        let orig_sub = ar_events
            .into_iter()
            .find(|ev| {
                ev.payload.get("settlement_id").and_then(|v| v.as_str()) == Some(pay_id)
                    || ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                        == Some(je_id.as_str())
            })
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "payment_id '{pay_id}' already exists as journal '{je_id}' without matching AR subledger record"
                ))
            })?;
        let orig_invoice_id = orig_sub
            .payload
            .get("invoice_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let orig_date = orig_sub
            .payload
            .get("settlement_date")
            .and_then(|v| v.as_str())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
        let orig_amount = orig_sub
            .payload
            .get("amount")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        let orig_booked_fn = orig_sub
            .payload
            .get("booked_functional_amount")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(orig_amount);
        let orig_cash_fn = orig_sub
            .payload
            .get("cash_functional_amount")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(orig_amount);
        let orig_fx_gl = orig_sub
            .payload
            .get("realized_fx_gain_loss")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        let orig_debit_acct = existing_je
            .entry
            .lines
            .iter()
            .find(|l| l.debit > Decimal::ZERO)
            .map(|l| l.account.as_str())
            .unwrap_or("");

        if orig_invoice_id != inv_id_trim
            || orig_date != Some(req.date)
            || orig_amount != req_amt
            || orig_debit_acct != dest_acct.code.as_str()
        {
            return Err(ErpError::Validation(format!(
                "payment_id '{pay_id}' was already used for invoice '{orig_invoice_id}' (amount {orig_amount} into {orig_debit_acct} on {:?}) and cannot be reused for invoice '{inv_id_trim}' (amount {req_amt} into {} on {})",
                orig_date,
                dest_acct.code.as_str(),
                req.date
            )));
        }

        let engine = build_finance_engine(ws)?;
        let open_item = engine
            .open_ar_items(ws.store(), ws.company(), NaiveDate::MAX)?
            .into_iter()
            .find(|i| i.invoice_id == inv_id_trim);
        let (rem_amt, rem_fn) = open_item
            .map(|i| (i.open_amount, i.open_functional_amount))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        return Ok(SubledgerSettlementPosting {
            settlement_id: pay_id.to_string(),
            invoice_id: inv_id_trim.to_string(),
            subledger: SubledgerKind::Ar,
            journal: existing_je,
            subledger_event_id: orig_sub.id,
            settled_amount: orig_amount,
            booked_functional_amount: orig_booked_fn,
            cash_functional_amount: orig_cash_fn,
            realized_fx_gain_loss: orig_fx_gl,
            remaining_open_amount: rem_amt,
            remaining_open_functional_amount: rem_fn,
        });
    }

    let engine = build_finance_engine(ws)?;
    let ar_req = ArReceiptRequest {
        receipt_id: pay_id.to_string(),
        company: ws.company().clone(),
        invoice_id: req.invoice_id.trim().to_string(),
        receipt_date: req.date,
        amount: round_ccy(req.amount, ws.currency()),
        currency: ws.currency(),
        fx_rate_to_functional: Decimal::ONE,
        cash_account: Some(dest_acct.code),
        reference: if req.reference.trim().is_empty() {
            pay_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
    };
    engine.post_ar_receipt(ws.store(), &actor, &ar_req)
}

/// Records a customer credit memo and optionally applies it to an open customer invoice.
pub fn record_customer_credit(
    ws: &BooksWorkspace,
    req: RecordCustomerCreditRequest,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.credit")?;
    let credit_id = req.credit_id.trim();
    let ccy = ws.currency();
    let sub = round_ccy(req.amount, ccy);
    let tax = round_ccy(req.tax_amount.unwrap_or(Decimal::ZERO), ccy);
    let grand = sub + tax;
    if credit_id.is_empty() || grand <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "credit_id and positive amount are required".into(),
        ));
    }
    let desc = if req.description.trim().is_empty() {
        format!("Customer credit {credit_id}")
    } else {
        req.description.trim().to_string()
    };
    let credit_inv = TaxInvoice {
        invoice_id: credit_id.to_string(),
        company: ws.company().clone(),
        series: "CRN".to_string(),
        folio: credit_id.to_string(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: date_to_utc(req.date),
        due_date: req.date,
        currency: ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: company_party_info(ws),
        buyer: PartyTaxInfo {
            legal_name: req.customer_name.trim().to_string(),
            tax_id: req.customer_id.trim().to_string(),
            country_iso2: "US".to_string(),
            postal_code: String::new(),
            state: String::new(),
            city: String::new(),
            street: String::new(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Credit".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "credit".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new(""),
            description: desc.clone(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: sub,
            line_total: sub,
            commodity_code: None,
            tax_category: "TAXABLE".to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: tax,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: sub,
        tax_total: tax,
        withholding_total: Decimal::ZERO,
        grand_total: grand,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let engine = build_finance_engine(ws)?;
    let posted = engine.post_ar_invoice(
        ws.store(),
        &actor,
        &credit_inv,
        ccy,
        Some(AccountCode::from(accounts::PRODUCT_REVENUE)),
    )?;
    if let Some(ref target_inv) = req.apply_to_invoice_id {
        engine.apply_credit_note(
            ws.store(),
            &actor,
            SubledgerKind::Ar,
            ws.company(),
            credit_id,
            target_inv.trim(),
            grand,
            req.date,
        )?;
    }

    Ok(BooksInvoice {
        invoice_id: credit_id.to_string(),
        date: req.date,
        due_date: req.date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: None,
        estimate_id: None,
        revenue_account: AccountCode::from(accounts::PRODUCT_REVENUE),
        lines: vec![],
        subtotal: -sub,
        tax_amount: -tax,
        tax_note: "Customer credit memo".to_string(),
        grand_total: -grand,
        open_amount: if req.apply_to_invoice_id.is_some() {
            Decimal::ZERO
        } else {
            -grand
        },
        status: if req.apply_to_invoice_id.is_some() {
            "applied".to_string()
        } else {
            "credit_open".to_string()
        },
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        payment_link_url: None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NormalizedPayoutItem {
    item_id: String,
    kind: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    invoice_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PayoutRecordedEnvelope {
    result: ProcessorPayoutResult,
    date: NaiveDate,
    bank_account: AccountCode,
    processor_account: AccountCode,
    fee_account: AccountCode,
    direct_revenue_account: AccountCode,
    items: Vec<NormalizedPayoutItem>,
}

/// Records a single or grouped payment-processor payout (multiple charges, refunds, processing
/// fees, and net bank deposit). Validates every item, reused charge ID, and payout math BEFORE
/// staging journals, and commits all journals + payout metadata in one atomic `append_expected_all`
/// batch so a rejected or interrupted request leaves zero partial postings.
pub fn record_processor_payout(
    ws: &BooksWorkspace,
    req: ProcessorPayoutRequest,
) -> ErpResult<ProcessorPayoutResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payments.payout")?;
    let payout_id = req.payout_id.trim();
    if payout_id.is_empty() {
        return Err(ErpError::Validation("payout_id must not be empty".into()));
    }

    let ccy = ws.currency();
    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, &req.bank_account)?;
    let proc_acct = require_active_account(&catalog, &req.processor_account)?;
    let fee_acct = require_active_account(&catalog, &req.fee_account)?;
    let rev_acct = match req
        .direct_revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => require_active_account(&catalog, c)?.code,
        None => AccountCode::from(accounts::PRODUCT_REVENUE),
    };

    let fee_amt = round_ccy(req.fee_amount.abs(), ccy);
    let net_dep = round_ccy(req.net_deposit, ccy);
    if net_dep <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "payout net_deposit must be positive".into(),
        ));
    }

    // Validate and normalize all payout items completely in memory first.
    let mut normalized_items: Vec<NormalizedPayoutItem> = Vec::with_capacity(req.items.len());
    let mut seen_item_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut gross_charges = Decimal::ZERO;
    let mut total_refunds = Decimal::ZERO;
    let mut clearing_lines: Vec<JournalLine> = Vec::new();
    let mut staged_proc_delta = Decimal::ZERO;

    if !req.items.is_empty() {
        for item in &req.items {
            let item_id = item.item_id.trim();
            if item_id.is_empty() {
                return Err(ErpError::Validation(
                    "settlement item_id must not be empty".into(),
                ));
            }
            if !seen_item_ids.insert(item_id.to_string()) {
                return Err(ErpError::Validation(format!(
                    "duplicate settlement item_id '{item_id}' in payout '{payout_id}'"
                )));
            }
            let amt = round_ccy(item.amount.abs(), ccy);
            if amt <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "settlement item '{item_id}' amount must be non-zero"
                )));
            }
            let norm_kind = match item.kind.trim().to_ascii_lowercase().as_str() {
                "charge" | "sale" => {
                    gross_charges += amt;
                    if item.invoice_id.is_none() {
                        clearing_lines.push(JournalLine::debit(
                            proc_acct.code.clone(),
                            amt,
                            ccy,
                            format!("Processor charge {item_id} ({})", item.description),
                        ));
                        clearing_lines.push(JournalLine::credit(
                            rev_acct.clone(),
                            amt,
                            ccy,
                            format!("Storefront revenue {item_id} ({})", item.description),
                        ));
                        staged_proc_delta += amt;
                    }
                    "charge".to_string()
                }
                "refund" => {
                    total_refunds += amt;
                    clearing_lines.push(JournalLine::debit(
                        rev_acct.clone(),
                        amt,
                        ccy,
                        format!("Customer refund {item_id} ({})", item.description),
                    ));
                    clearing_lines.push(JournalLine::credit(
                        proc_acct.code.clone(),
                        amt,
                        ccy,
                        format!("Processor refund clearing {item_id}"),
                    ));
                    staged_proc_delta -= amt;
                    "refund".to_string()
                }
                other => {
                    return Err(ErpError::Validation(format!(
                        "unsupported settlement item kind '{other}': expected 'charge' or 'refund'"
                    )));
                }
            };
            normalized_items.push(NormalizedPayoutItem {
                item_id: item_id.to_string(),
                kind: norm_kind,
                amount: amt,
                invoice_id: item
                    .invoice_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
            });
        }
    } else if let Some(g) = req.gross_collected {
        gross_charges = round_ccy(g, ccy);
    } else {
        gross_charges = net_dep + fee_amt;
    }

    let expected_clearing = gross_charges - total_refunds;
    let expected_net = expected_clearing - fee_amt;
    if expected_clearing <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "payout '{payout_id}' net clearing amount ({expected_clearing}) must be positive"
        )));
    }
    if expected_net != net_dep {
        return Err(ErpError::Validation(format!(
            "payout '{payout_id}' math mismatch: gross ({gross_charges}) - refunds ({total_refunds}) - fees ({fee_amt}) = {expected_net}, but net_deposit = {net_dep}"
        )));
    }

    // Load all prior payouts to verify strict idempotent replay AND block reused charge/refund IDs.
    let all_prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payout".to_string()),
        event_type: Some("books.payout_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in all_prior {
        if let Ok(rec) = serde_json::from_value::<PayoutRecordedEnvelope>(ev.payload.clone()) {
            if rec.result.payout_id == payout_id {
                if rec.date != req.date
                    || rec.bank_account != bank_acct.code
                    || rec.processor_account != proc_acct.code
                    || rec.fee_account != fee_acct.code
                    || rec.direct_revenue_account != rev_acct
                    || rec.result.gross_charges != gross_charges
                    || rec.result.total_refunds != total_refunds
                    || rec.result.fee_amount != fee_amt
                    || rec.result.net_deposit != net_dep
                    || rec.items != normalized_items
                {
                    return Err(ErpError::Validation(format!(
                        "payout_id '{payout_id}' was already recorded with different payload (date={}, bank={}, gross={}, refunds={}, fee={}, net={}) and cannot be overwritten",
                        rec.date,
                        rec.bank_account.as_str(),
                        rec.result.gross_charges,
                        rec.result.total_refunds,
                        rec.result.fee_amount,
                        rec.result.net_deposit
                    )));
                }
                let mut replay = rec.result;
                replay.idempotent_replay = true;
                return Ok(replay);
            }
            for used in &rec.items {
                if seen_item_ids.contains(&used.item_id) {
                    return Err(ErpError::Validation(format!(
                        "settlement item '{}' was already settled in payout '{}'",
                        used.item_id, rec.result.payout_id
                    )));
                }
            }
        } else if let Ok(mut prev) = serde_json::from_value::<ProcessorPayoutResult>(ev.payload)
            && prev.payout_id == payout_id
        {
            if prev.fee_amount != fee_amt
                || prev.net_deposit != net_dep
                || prev.gross_charges != gross_charges
                || prev.total_refunds != total_refunds
            {
                return Err(ErpError::Validation(format!(
                    "payout_id '{payout_id}' was already recorded with net {} / fee {} and cannot be replayed with net {net_dep} / fee {fee_amt}",
                    prev.net_deposit, prev.fee_amount
                )));
            }
            prev.idempotent_replay = true;
            return Ok(prev);
        }
    }

    // All validation passed. Stage clearing journal (if any) + payout journal in memory — ZERO writes yet!
    let engine = build_finance_engine(ws)?;
    let mut je_ids: Vec<String> = Vec::new();
    let mut batch: Vec<EventEnvelope> = Vec::new();
    let items_je_id = format!("PAYOUT-ITEMS-{payout_id}");
    let payout_je_id = format!("PAYOUT-{payout_id}");
    let has_items_je = !clearing_lines.is_empty();

    if has_items_je {
        let je = JournalEntry {
            id: items_je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("PAYOUT:{payout_id}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: clearing_lines,
            posted_by: actor.id.clone(),
        };
        let (posted_items, items_ev) = engine.prepare_journal(ws.store(), &actor, je)?;
        je_ids.push(posted_items.entry.id);
        batch.push(items_ev);
    }

    let mut payout_lines = vec![JournalLine::debit(
        bank_acct.code.clone(),
        net_dep,
        ccy,
        format!("Processor payout deposit {payout_id}"),
    )];
    if fee_amt > Decimal::ZERO {
        payout_lines.push(JournalLine::debit(
            fee_acct.code.clone(),
            fee_amt,
            ccy,
            format!("Payment processing fee on payout {payout_id}"),
        ));
    }
    payout_lines.push(JournalLine::credit(
        proc_acct.code.clone(),
        expected_clearing,
        ccy,
        format!("Clear processor settlement {payout_id}"),
    ));
    staged_proc_delta -= expected_clearing;

    let payout_je = JournalEntry {
        id: payout_je_id.clone(),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: if req.reference.trim().is_empty() {
            payout_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
        source_event_id: None,
        reverses_entry_id: None,
        lines: payout_lines,
        posted_by: actor.id.clone(),
    };
    let (posted_payout, payout_ev) = engine.prepare_journal(ws.store(), &actor, payout_je)?;
    je_ids.push(posted_payout.entry.id);
    batch.push(payout_ev);

    let tb_before = engine.trial_balance(ws.store(), ws.company(), NaiveDate::MAX)?;
    let remaining_proc = tb_before.account_debit_minus_credit(proc_acct.code.as_str()) + staged_proc_delta;

    let result = ProcessorPayoutResult {
        payout_id: payout_id.to_string(),
        idempotent_replay: false,
        gross_charges,
        total_refunds,
        fee_amount: fee_amt,
        net_deposit: net_dep,
        remaining_processor_balance: remaining_proc,
        journal_entry_ids: je_ids,
    };
    let meta = PayoutRecordedEnvelope {
        result: result.clone(),
        date: req.date,
        bank_account: bank_acct.code,
        processor_account: proc_acct.code,
        fee_account: fee_acct.code,
        direct_revenue_account: rev_acct,
        items: normalized_items,
    };
    let meta_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_payout",
        payout_id,
        "books.payout_recorded",
        serde_json::to_value(&meta)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    batch.push(meta_ev);

    let mut expected: Vec<(&str, &str, u64)> = vec![
        ("books_payout", payout_id, 0),
        ("journal", &payout_je_id, 0),
    ];
    if has_items_je {
        expected.push(("journal", &items_je_id, 0));
    }
    ws.store().append_expected_all(&expected, &batch)?;
    Ok(result)
}

/// Lists all customer invoices with live open/overdue aging verified against GL `1200`.
pub fn list_customer_invoices(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<CustomerInvoicesReport> {
    let engine = build_finance_engine(ws)?;
    let open_items = engine.open_ar_items(ws.store(), ws.company(), as_of)?;
    let open_map: BTreeMap<String, _> = open_items
        .into_iter()
        .map(|i| (i.invoice_id.clone(), i))
        .collect();

    let link_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payment_link".to_string()),
        ..Default::default()
    })?;
    let mut links = BTreeMap::new();
    for ev in link_events {
        if let Ok(rec) = serde_json::from_value::<PaymentLinkRecord>(ev.payload) {
            links.insert(rec.invoice_id, (rec.amount, rec.checkout_url));
        }
    }

    let meta_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_invoice".to_string()),
        event_type: Some("books.invoice_recorded".to_string()),
        ..Default::default()
    })?;

    let mut seen = std::collections::BTreeSet::new();
    let mut invoices = Vec::new();
    let mut total_open = Decimal::ZERO;
    let mut total_overdue = Decimal::ZERO;

    for ev in meta_events {
        let m: InvoiceMetaPayload = serde_json::from_value(ev.payload)?;
        if m.date > as_of {
            continue;
        }
        seen.insert(m.invoice_id.clone());
        let (open_amt, days_past, bucket, status) = match open_map.get(&m.invoice_id) {
            Some(it) => {
                let st = if it.days_past_due > 0 {
                    "overdue"
                } else if it.open_amount < m.grand_total {
                    "partial"
                } else {
                    "open"
                };
                (it.open_amount, it.days_past_due, it.bucket, st.to_string())
            }
            None => (Decimal::ZERO, 0, AgingBucket::Current, "paid".to_string()),
        };
        total_open += open_amt;
        if days_past > 0 && open_amt > Decimal::ZERO {
            total_overdue += open_amt;
        }
        invoices.push(BooksInvoice {
            payment_link_url: links
                .remove(&m.invoice_id)
                .filter(|(amount, _)| open_amt > Decimal::ZERO && *amount == open_amt)
                .map(|(_, url)| url),
            invoice_id: m.invoice_id,
            date: m.date,
            due_date: m.due_date,
            customer_id: m.customer_id,
            customer_name: m.customer_name,
            shipment_id: m.shipment_id,
            estimate_id: m.estimate_id,
            revenue_account: m.revenue_account,
            lines: m.lines,
            subtotal: m.subtotal,
            tax_amount: m.tax_amount,
            tax_note: m.tax_note,
            grand_total: m.grand_total,
            open_amount: open_amt,
            status,
            days_past_due: days_past,
            aging_bucket: bucket,
            journal_entry_id: m.journal_entry_id,
        });
    }

    for (id, it) in open_map {
        if seen.contains(&id) {
            continue;
        }
        total_open += it.open_amount;
        if it.days_past_due > 0 && it.open_amount > Decimal::ZERO {
            total_overdue += it.open_amount;
        }
        invoices.push(BooksInvoice {
            invoice_id: it.invoice_id.clone(),
            date: it.issue_date,
            due_date: it.due_date,
            customer_id: it.counterparty_tax_id,
            customer_name: it.counterparty_name,
            shipment_id: None,
            estimate_id: None,
            revenue_account: AccountCode::from(accounts::PRODUCT_REVENUE),
            lines: vec![],
            subtotal: it.original_amount,
            tax_amount: Decimal::ZERO,
            tax_note: String::new(),
            grand_total: it.original_amount,
            open_amount: it.open_amount,
            status: if it.open_amount < Decimal::ZERO {
                "credit_open".to_string()
            } else if it.days_past_due > 0 {
                "overdue".to_string()
            } else {
                "open".to_string()
            },
            days_past_due: it.days_past_due,
            aging_bucket: it.bucket,
            journal_entry_id: it.journal_entry_id,
            payment_link_url: None,
        });
    }

    let tb = engine.trial_balance(ws.store(), ws.company(), as_of)?;
    let gl_ar = tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE);

    Ok(CustomerInvoicesReport {
        as_of,
        invoices,
        total_open_invoices: total_open,
        total_overdue_invoices: total_overdue,
        gl_ar_balance: gl_ar,
        reconciles_to_gl: total_open == gl_ar,
    })
}

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, InvoiceKind, LotId,
    PartId, PartyTaxInfo, PlantId, Qty, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit,
    accounts,
};
use bomcad_finance::{
    AgingBucket, ApPaymentRequest, SubledgerKind, SubledgerSettlementPosting,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
    ValuationMethod,
};

use crate::accounts::{build_finance_engine, load_accounts_catalog, require_active_account};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, DEFAULT_PLANT, DEFAULT_STORAGE_LOCATION, date_to_utc,
    de_decimal_flex, round_ccy,
};
use crate::vault::BooksWorkspace;

/// Small-business purchase order record persisted as `books.po_created`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksPurchaseOrder {
    pub po_id: String,
    pub date: NaiveDate,
    pub vendor_id: String,
    pub vendor_name: String,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePoRequest {
    pub po_id: String,
    pub date: NaiveDate,
    #[serde(default = "default_vendor_id")]
    pub vendor_id: String,
    #[serde(default = "default_vendor_name")]
    pub vendor_name: String,
    pub part_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_vendor_id() -> String {
    "V-SUPPLIER".to_string()
}

fn default_vendor_name() -> String {
    "Primary Supplier".to_string()
}

/// Recorded stock receipt linking PO, lot, FIFO cost layer, and paired GL `1300` / `2110` journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksGoodsReceipt {
    pub receipt_id: String,
    pub po_id: String,
    pub date: NaiveDate,
    pub part_id: PartId,
    pub lot_id: LotId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    pub stock_event_id: String,
    pub journal_entry_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivePoRequest {
    pub receipt_id: String,
    pub po_id: String,
    pub date: NaiveDate,
    pub lot_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    /// Optional explicit unit cost override (defaults to the PO's unit price).
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Vendor bill persisted in canonical `bomcad-finance` AP subledger + Books metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksBill {
    /// Unique internal AP subledger ID (scoped so distinct vendors can reuse printed references).
    pub internal_bill_id: String,
    pub bill_id: String,
    pub vendor_id: String,
    pub vendor_name: String,
    pub printed_reference: String,
    pub date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    pub offset_account: AccountCode,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_amount: Decimal,
    pub status: String,
    pub days_past_due: i64,
    pub aging_bucket: AgingBucket,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordBillRequest {
    pub bill_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    #[serde(default = "default_vendor_id")]
    pub vendor_id: String,
    #[serde(default = "default_vendor_name")]
    pub vendor_name: String,
    #[serde(default)]
    pub printed_reference: String,
    /// When provided, matches the bill to a prior goods receipt and clears `2110` GR/IR Clearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    /// Optional offset account (defaults to `2110` GR/IR when `receipt_id` is set, else `6320` Supplies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_account: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayBillRequest {
    pub payment_id: String,
    /// Either `internal_bill_id` or `bill_id` (if unambiguous).
    pub bill_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    /// Paying account (`1100` Checking, `2050` Business Credit Card, or any custom Bank/Card account).
    pub pay_from_account: String,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordVendorCreditRequest {
    pub credit_id: String,
    pub date: NaiveDate,
    pub vendor_id: String,
    pub vendor_name: String,
    pub offset_account: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub description: String,
    /// Optional bill ID to immediately apply this vendor credit against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_to_bill_id: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorBillsReport {
    pub as_of: NaiveDate,
    pub bills: Vec<BooksBill>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_bills: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_overdue_bills: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_ap_balance: Decimal,
    pub reconciles_to_gl: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BillMetaPayload {
    internal_bill_id: String,
    bill_id: String,
    vendor_id: String,
    vendor_name: String,
    printed_reference: String,
    date: NaiveDate,
    due_date: NaiveDate,
    receipt_id: Option<String>,
    offset_account: AccountCode,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    journal_entry_id: String,
    attachment_id: Option<String>,
}

/// Creates a purchase order in the private vault (idempotent by `po_id`).
pub fn create_purchase_order(
    ws: &BooksWorkspace,
    req: CreatePoRequest,
) -> ErpResult<BooksPurchaseOrder> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.po.create")?;
    let po_id = req.po_id.trim();
    if po_id.is_empty() {
        return Err(ErpError::Validation("po_id must not be empty".into()));
    }
    if req.part_id.trim().is_empty() {
        return Err(ErpError::Validation("part_id must not be empty".into()));
    }
    if req.quantity <= Decimal::ZERO || req.unit_price <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "PO quantity and unit_price must be positive".into(),
        ));
    }

    let existing = list_purchase_orders(ws)?;
    if let Some(found) = existing.into_iter().find(|p| p.po_id == po_id) {
        return Ok(found);
    }

    let total = round_ccy(req.quantity * req.unit_price, ws.currency());
    let po = BooksPurchaseOrder {
        po_id: po_id.to_string(),
        date: req.date,
        vendor_id: req.vendor_id.trim().to_string(),
        vendor_name: req.vendor_name.trim().to_string(),
        part_id: PartId::new(req.part_id.trim()),
        description: if req.description.trim().is_empty() {
            format!("Purchase {} ({})", req.part_id.trim(), po_id)
        } else {
            req.description.trim().to_string()
        },
        quantity: req.quantity,
        unit_price: round_ccy(req.unit_price, ws.currency()),
        total_amount: total,
        received_qty: Decimal::ZERO,
        status: "open".to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        Some(PlantId::new(DEFAULT_PLANT)),
        &actor.id,
        BOOKS_WRITER_ID,
        "books_po",
        po_id,
        "books.po_created",
        serde_json::to_value(&po)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(po)
}

/// Lists all purchase orders with live received quantities derived from `books.po_received` events.
pub fn list_purchase_orders(ws: &BooksWorkspace) -> ErpResult<Vec<BooksPurchaseOrder>> {
    let po_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_po".to_string()),
        ..Default::default()
    })?;
    let mut map: BTreeMap<String, BooksPurchaseOrder> = BTreeMap::new();
    for ev in po_events {
        if ev.event_type == "books.po_created" {
            let po: BooksPurchaseOrder = serde_json::from_value(ev.payload)?;
            map.insert(po.po_id.clone(), po);
        }
    }
    let rec_events = list_goods_receipts(ws)?;
    for rec in rec_events {
        if let Some(po) = map.get_mut(&rec.po_id) {
            po.received_qty += rec.quantity;
            if po.received_qty >= po.quantity {
                po.status = "received".to_string();
            } else if po.received_qty > Decimal::ZERO {
                po.status = "partially_received".to_string();
            }
        }
    }
    Ok(map.into_values().collect())
}

/// Lists all recorded goods receipts in the vault.
pub fn list_goods_receipts(ws: &BooksWorkspace) -> ErpResult<Vec<BooksGoodsReceipt>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_receipt".to_string()),
        event_type: Some("books.po_received".to_string()),
        ..Default::default()
    })?;
    let mut out = Vec::new();
    for ev in events {
        let rec: BooksGoodsReceipt = serde_json::from_value(ev.payload)?;
        out.push(rec);
    }
    Ok(out)
}

/// Receives inventory against a PO via canonical `LedgerService::post_movement` (101 FIFO lot receipt),
/// posting `Dr 1300 Raw Inventory / Cr 2110 GR/IR Clearing` atomically. Idempotent by `receipt_id`.
pub fn receive_purchase_order(
    ws: &BooksWorkspace,
    req: ReceivePoRequest,
) -> ErpResult<BooksGoodsReceipt> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.po.receive")?;
    let receipt_id = req.receipt_id.trim();
    if receipt_id.is_empty() {
        return Err(ErpError::Validation("receipt_id must not be empty".into()));
    }
    if req.lot_id.trim().is_empty() {
        return Err(ErpError::Validation("lot_id must not be empty".into()));
    }
    if req.quantity <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "receive quantity must be positive".into(),
        ));
    }

    if let Some(existing) = list_goods_receipts(ws)?
        .into_iter()
        .find(|r| r.receipt_id == receipt_id)
    {
        return Ok(existing);
    }

    let po = list_purchase_orders(ws)?
        .into_iter()
        .find(|p| p.po_id == req.po_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("purchase order '{}' not found", req.po_id)))?;

    let unit_cost = round_ccy(req.unit_cost.unwrap_or(po.unit_price), ws.currency());
    if unit_cost <= Decimal::ZERO {
        return Err(ErpError::Validation("unit_cost must be positive".into()));
    }

    let policy = LedgerPolicy::new(ws.currency())
        .with_writer(BOOKS_WRITER_ID)
        .with_part(PartValuationConfig::new(
            po.part_id.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            ws.currency(),
        ));

    let mut movement = MovementRequest::goods_receipt_po(
        ws.company().clone(),
        PlantId::new(DEFAULT_PLANT),
        StorageLocation::new(DEFAULT_STORAGE_LOCATION),
        po.part_id.clone(),
        Qty::new(req.quantity, Unit::Ea),
        unit_cost,
        req.date,
        format!("{}:{}", po.po_id, receipt_id),
    );
    movement.lot_id = Some(LotId::new(req.lot_id.trim()));
    movement.order_id = Some(po.po_id.clone());

    let posted = LedgerService::post_movement(ws.store(), &actor, &policy, movement)?;
    let je_id = posted
        .journal_entry
        .as_ref()
        .map(|j| j.id.clone())
        .unwrap_or_default();

    let rec = BooksGoodsReceipt {
        receipt_id: receipt_id.to_string(),
        po_id: po.po_id,
        date: req.date,
        part_id: po.part_id,
        lot_id: LotId::new(req.lot_id.trim()),
        quantity: req.quantity,
        unit_cost,
        total_cost: round_ccy(req.quantity * unit_cost, ws.currency()),
        stock_event_id: posted.stock_event_id.to_string(),
        journal_entry_id: je_id,
    };
    let meta_ev = EventEnvelope::new(
        ws.company().clone(),
        Some(PlantId::new(DEFAULT_PLANT)),
        &actor.id,
        BOOKS_WRITER_ID,
        "books_receipt",
        receipt_id,
        "books.po_received",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[meta_ev])?;
    Ok(rec)
}

/// Computes a vendor-scoped internal bill ID so two distinct vendors can reuse the same printed
/// invoice reference without colliding in the AP subledger.
pub fn scoped_internal_bill_id(vendor_id: &str, bill_id: &str) -> String {
    let v = vendor_id.trim();
    let b = bill_id.trim();
    if b.starts_with(&format!("{v}::")) {
        b.to_string()
    } else {
        format!("{v}::{b}")
    }
}

/// Posts a vendor bill into canonical `bomcad-finance` AP subledger + GL (`2100`), clearing `2110`
/// GR/IR when matched to a receipt or debiting the chosen small-business expense account.
/// Idempotent by `(vendor_id, bill_id)`.
pub fn record_vendor_bill(ws: &BooksWorkspace, req: RecordBillRequest) -> ErpResult<BooksBill> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.bills.record")?;
    let bill_id = req.bill_id.trim();
    if bill_id.is_empty() {
        return Err(ErpError::Validation("bill_id must not be empty".into()));
    }
    let vendor_id = req.vendor_id.trim();
    if vendor_id.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }
    let amt = round_ccy(req.amount, ws.currency());
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation("bill amount must be positive".into()));
    }

    let internal_id = scoped_internal_bill_id(vendor_id, bill_id);
    let printed_ref = if req.printed_reference.trim().is_empty() {
        bill_id.to_string()
    } else {
        req.printed_reference.trim().to_string()
    };

    let existing_bills = list_vendor_bills(ws, NaiveDate::MAX)?.bills;
    if let Some(existing) = existing_bills
        .iter()
        .find(|b| b.internal_bill_id == internal_id)
    {
        if existing.amount != amt || existing.date != req.date {
            return Err(ErpError::Validation(format!(
                "bill '{}' for vendor '{}' already exists with amount {} on {} (cannot alter to {} on {})",
                bill_id, vendor_id, existing.amount, existing.date, amt, req.date
            )));
        }
        return Ok(existing.clone());
    }

    // Prevent manually keying a duplicate bill for an obligation already posted via Copilot 3-way match.
    if let Some(dup_matched) = existing_bills.iter().find(|b| {
        b.vendor_id.eq_ignore_ascii_case(vendor_id)
            && b.printed_reference.eq_ignore_ascii_case(&printed_ref)
    }) {
        return Err(ErpError::Validation(format!(
            "vendor '{}' already has recorded bill '{}' (internal id '{}'); cannot create duplicate payable obligation",
            vendor_id, printed_ref, dup_matched.internal_bill_id
        )));
    }

    // Validate receipt match if provided
    let mut resolved_part = PartId::new("");
    let mut resolved_vendor_name = req.vendor_name.trim().to_string();
    if let Some(ref rec_id) = req.receipt_id {
        let rec = list_goods_receipts(ws)?
            .into_iter()
            .find(|r| r.receipt_id == rec_id.trim())
            .ok_or_else(|| ErpError::NotFound(format!("goods receipt '{rec_id}' not found")))?;
        resolved_part = rec.part_id.clone();
        if resolved_vendor_name == default_vendor_name()
            && let Some(po) = list_purchase_orders(ws)?
                .into_iter()
                .find(|p| p.po_id == rec.po_id)
        {
            resolved_vendor_name = po.vendor_name;
        }
    }

    let catalog = load_accounts_catalog(ws)?;
    let offset_code = match req.offset_account.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => require_active_account(&catalog, c)?.code,
        None if req.receipt_id.is_some() => AccountCode::from(accounts::GR_IR_CLEARING),
        None => AccountCode::from(crate::accounts::small_biz_accounts::OFFICE_SHOP_SUPPLIES),
    };

    let due_date = req.due_date.unwrap_or_else(|| req.date + chrono::Duration::days(30));
    let desc = if req.description.trim().is_empty() {
        format!("Supplier bill {} ({})", printed_ref, resolved_vendor_name)
    } else {
        req.description.trim().to_string()
    };

    let tax_invoice = TaxInvoice {
        invoice_id: internal_id.clone(),
        company: ws.company().clone(),
        series: "BILL".to_string(),
        folio: printed_ref.clone(),
        kind: InvoiceKind::Standard,
        issue_datetime: date_to_utc(req.date),
        due_date,
        currency: ws.currency(),
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: resolved_vendor_name.clone(),
            tax_id: vendor_id.to_string(),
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
        buyer: company_party_info(ws),
        payment_terms: "Net 30".to_string(),
        payment_method: "AP".to_string(),
        payment_form: "transfer".to_string(),
        buyer_reference: req.receipt_id.clone(),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: resolved_part,
            description: desc.clone(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: amt,
            line_total: amt,
            commodity_code: None,
            tax_category: "EXEMPT".to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: amt,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: amt,
        reference_po: req.receipt_id.clone(),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let engine = build_finance_engine(ws)?;
    let posted = engine.post_ap_invoice(
        ws.store(),
        &actor,
        &tax_invoice,
        ws.currency(),
        Some(offset_code.clone()),
    )?;

    let meta_payload = BillMetaPayload {
        internal_bill_id: internal_id.clone(),
        bill_id: bill_id.to_string(),
        vendor_id: vendor_id.to_string(),
        vendor_name: resolved_vendor_name.clone(),
        printed_reference: printed_ref.clone(),
        date: req.date,
        due_date,
        receipt_id: req.receipt_id.clone(),
        offset_account: offset_code.clone(),
        description: desc.clone(),
        amount: amt,
        journal_entry_id: posted.journal.entry.id.clone(),
        attachment_id: req.attachment_id.clone(),
    };
    let meta_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_bill",
        &internal_id,
        "books.bill_recorded",
        serde_json::to_value(&meta_payload)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[meta_ev])?;

    Ok(BooksBill {
        internal_bill_id: internal_id,
        bill_id: bill_id.to_string(),
        vendor_id: vendor_id.to_string(),
        vendor_name: resolved_vendor_name,
        printed_reference: printed_ref,
        date: req.date,
        due_date,
        receipt_id: req.receipt_id,
        offset_account: offset_code,
        description: desc,
        amount: amt,
        open_amount: amt,
        status: "open".to_string(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        attachment_id: req.attachment_id,
    })
}

/// Pays all or part of an open vendor bill from any Bank or Business Credit Card account.
/// Idempotent by `payment_id`.
pub fn pay_vendor_bill(
    ws: &BooksWorkspace,
    req: PayBillRequest,
) -> ErpResult<SubledgerSettlementPosting> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.bills.pay")?;
    let pay_id = req.payment_id.trim();
    if pay_id.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let catalog = load_accounts_catalog(ws)?;
    let pay_acct = require_active_account(&catalog, &req.pay_from_account)?;

    let internal_id = resolve_bill_internal_id(ws, &req.bill_id, req.vendor_id.as_deref())?;
    let je_id = format!("AP-PAY-{pay_id}");
    let req_amt = round_ccy(req.amount, ws.currency());

    // Strict idempotency check: if `payment_id` already exists, verify EVERY key parameter
    // (bill, date, amount, paying account) matches the original event and return the original
    // subledger_event_id and booked amounts; reject reuse of the same payment_id on a different bill/payment!
    if let Some(existing_je) = crate::accounts::find_existing_journal(ws, &je_id)? {
        let ap_events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".to_string()),
            event_type: Some("ap.payment_posted".to_string()),
            ..Default::default()
        })?;
        let orig_sub = ap_events
            .into_iter()
            .find(|ev| {
                ev.payload.get("settlement_id").and_then(|v| v.as_str()) == Some(pay_id)
                    || ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                        == Some(je_id.as_str())
            })
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "payment_id '{pay_id}' already exists as journal '{je_id}' without matching AP subledger record"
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
        let orig_credit_acct = existing_je
            .entry
            .lines
            .iter()
            .find(|l| l.credit > Decimal::ZERO)
            .map(|l| l.account.as_str())
            .unwrap_or("");

        if orig_invoice_id != internal_id
            || orig_date != Some(req.date)
            || orig_amount != req_amt
            || orig_credit_acct != pay_acct.code.as_str()
        {
            return Err(ErpError::Validation(format!(
                "payment_id '{pay_id}' was already used for bill '{orig_invoice_id}' (amount {orig_amount} from {orig_credit_acct} on {:?}) and cannot be reused for bill '{internal_id}' (amount {req_amt} from {} on {})",
                orig_date,
                pay_acct.code.as_str(),
                req.date
            )));
        }

        let engine = build_finance_engine(ws)?;
        let open_item = engine
            .open_ap_items(ws.store(), ws.company(), NaiveDate::MAX)?
            .into_iter()
            .find(|i| i.invoice_id == internal_id);
        let (rem_amt, rem_fn) = open_item
            .map(|i| (i.open_amount, i.open_functional_amount))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        return Ok(SubledgerSettlementPosting {
            settlement_id: pay_id.to_string(),
            invoice_id: internal_id,
            subledger: SubledgerKind::Ap,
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
    let ap_req = ApPaymentRequest {
        payment_id: pay_id.to_string(),
        company: ws.company().clone(),
        invoice_id: internal_id,
        payment_date: req.date,
        amount: round_ccy(req.amount, ws.currency()),
        currency: ws.currency(),
        fx_rate_to_functional: Decimal::ONE,
        cash_account: Some(pay_acct.code),
        reference: if req.reference.trim().is_empty() {
            pay_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
    };
    engine.post_ap_payment(ws.store(), &actor, &ap_req)
}

/// Records a vendor credit note and optionally applies it to an open bill.
pub fn record_vendor_credit(
    ws: &BooksWorkspace,
    req: RecordVendorCreditRequest,
) -> ErpResult<BooksBill> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.bills.credit")?;
    let credit_id = req.credit_id.trim();
    if credit_id.is_empty() {
        return Err(ErpError::Validation("credit_id must not be empty".into()));
    }
    let amt = round_ccy(req.amount, ws.currency());
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation("credit amount must be positive".into()));
    }
    let catalog = load_accounts_catalog(ws)?;
    let offset = require_active_account(&catalog, &req.offset_account)?;
    let internal_credit_id = scoped_internal_bill_id(&req.vendor_id, credit_id);
    let desc = if req.description.trim().is_empty() {
        format!("Vendor credit {} from {}", credit_id, req.vendor_name.trim())
    } else {
        req.description.trim().to_string()
    };

    let credit_inv = TaxInvoice {
        invoice_id: internal_credit_id.clone(),
        company: ws.company().clone(),
        series: "VCR".to_string(),
        folio: credit_id.to_string(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: date_to_utc(req.date),
        due_date: req.date,
        currency: ws.currency(),
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: req.vendor_name.trim().to_string(),
            tax_id: req.vendor_id.trim().to_string(),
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
        buyer: company_party_info(ws),
        payment_terms: "Credit".to_string(),
        payment_method: "AP".to_string(),
        payment_form: "credit".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new(""),
            description: desc.clone(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: amt,
            line_total: amt,
            commodity_code: None,
            tax_category: "EXEMPT".to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: amt,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: amt,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let engine = build_finance_engine(ws)?;
    let posted = engine.post_ap_invoice(
        ws.store(),
        &actor,
        &credit_inv,
        ws.currency(),
        Some(offset.code.clone()),
    )?;

    if let Some(ref target_bill) = req.apply_to_bill_id {
        let target_internal =
            resolve_bill_internal_id(ws, target_bill, Some(&req.vendor_id))?;
        engine.apply_credit_note(
            ws.store(),
            &actor,
            SubledgerKind::Ap,
            ws.company(),
            &internal_credit_id,
            &target_internal,
            amt,
            req.date,
        )?;
    }

    Ok(BooksBill {
        internal_bill_id: internal_credit_id,
        bill_id: credit_id.to_string(),
        vendor_id: req.vendor_id.trim().to_string(),
        vendor_name: req.vendor_name.trim().to_string(),
        printed_reference: credit_id.to_string(),
        date: req.date,
        due_date: req.date,
        receipt_id: None,
        offset_account: offset.code,
        description: desc,
        amount: -amt,
        open_amount: if req.apply_to_bill_id.is_some() {
            Decimal::ZERO
        } else {
            -amt
        },
        status: if req.apply_to_bill_id.is_some() {
            "applied".to_string()
        } else {
            "credit_open".to_string()
        },
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        attachment_id: None,
    })
}

/// Returns all vendor bills with live open/overdue balances from `bomcad-finance` verified against GL `2100`.
pub fn list_vendor_bills(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<VendorBillsReport> {
    let engine = build_finance_engine(ws)?;
    let open_items = engine.open_ap_items(ws.store(), ws.company(), as_of)?;
    let open_map: BTreeMap<String, _> = open_items
        .into_iter()
        .map(|i| (i.invoice_id.clone(), i))
        .collect();

    let meta_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_bill".to_string()),
        event_type: Some("books.bill_recorded".to_string()),
        ..Default::default()
    })?;

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut bills = Vec::new();
    let mut total_open = Decimal::ZERO;
    let mut total_overdue = Decimal::ZERO;

    for ev in meta_events {
        let m: BillMetaPayload = serde_json::from_value(ev.payload)?;
        if m.date > as_of {
            continue;
        }
        seen_ids.insert(m.internal_bill_id.clone());
        let (open_amt, days_past, bucket, status) = match open_map.get(&m.internal_bill_id) {
            Some(it) => {
                let st = if it.days_past_due > 0 {
                    "overdue"
                } else if it.open_amount < m.amount {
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
        bills.push(BooksBill {
            internal_bill_id: m.internal_bill_id,
            bill_id: m.bill_id,
            vendor_id: m.vendor_id,
            vendor_name: m.vendor_name,
            printed_reference: m.printed_reference,
            date: m.date,
            due_date: m.due_date,
            receipt_id: m.receipt_id,
            offset_account: m.offset_account,
            description: m.description,
            amount: m.amount,
            open_amount: open_amt,
            status,
            days_past_due: days_past,
            aging_bucket: bucket,
            journal_entry_id: m.journal_entry_id,
            attachment_id: m.attachment_id,
        });
    }

    // Also include any open AP subledger items posted directly via `bomcad-finance` / Copilot 3-way match!
    for (id, it) in open_map {
        if seen_ids.contains(&id) {
            continue;
        }
        total_open += it.open_amount;
        if it.days_past_due > 0 && it.open_amount > Decimal::ZERO {
            total_overdue += it.open_amount;
        }
        let (vendor_id, printed_ref, display_bill_id, desc) = match &it.purchase {
            Some(mp) => (
                mp.vendor_id.as_str().to_string(),
                mp.invoice_number.clone(),
                it.invoice_id.clone(),
                format!("Matched PO {} bill {}", mp.po_id, mp.invoice_number),
            ),
            None => (
                it.counterparty_tax_id.clone(),
                it.invoice_id.clone(),
                it.invoice_id.clone(),
                "AP Subledger Item".to_string(),
            ),
        };
        bills.push(BooksBill {
            internal_bill_id: it.invoice_id.clone(),
            bill_id: display_bill_id,
            vendor_id,
            vendor_name: it.counterparty_name,
            printed_reference: printed_ref,
            date: it.issue_date,
            due_date: it.due_date,
            receipt_id: it.purchase.as_ref().map(|mp| mp.po_id.clone()),
            offset_account: it.control_account,
            description: desc,
            amount: it.original_amount,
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
            attachment_id: None,
        });
    }

    let tb = engine.trial_balance(ws.store(), ws.company(), as_of)?;
    let gl_ap = -tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE);

    Ok(VendorBillsReport {
        as_of,
        bills,
        total_open_bills: total_open,
        total_overdue_bills: total_overdue,
        gl_ap_balance: gl_ap,
        reconciles_to_gl: total_open == gl_ap,
    })
}

fn resolve_bill_internal_id(
    ws: &BooksWorkspace,
    bill_id: &str,
    vendor_id: Option<&str>,
) -> ErpResult<String> {
    let trimmed = bill_id.trim();
    let all = list_vendor_bills(ws, NaiveDate::MAX)?.bills;

    // 1. Exact internal_bill_id match (works verbatim for both Books bills and Copilot `matched/...` bills).
    if let Some(exact) = all.iter().find(|b| b.internal_bill_id == trimmed) {
        if let Some(v) = vendor_id.map(str::trim).filter(|s| !s.is_empty())
            && !exact.vendor_id.eq_ignore_ascii_case(v)
        {
            return Err(ErpError::Validation(format!(
                "bill '{}' belongs to vendor '{}', not '{}'",
                trimmed, exact.vendor_id, v
            )));
        }
        return Ok(exact.internal_bill_id.clone());
    }

    // 2. Scoped lookup by `(vendor_id, bill_id / printed_reference)` across BOTH Books & Copilot open bills.
    if let Some(v) = vendor_id.map(str::trim).filter(|s| !s.is_empty()) {
        let scoped: Vec<_> = all
            .iter()
            .filter(|b| {
                b.vendor_id.eq_ignore_ascii_case(v)
                    && (b.bill_id == trimmed || b.printed_reference == trimmed)
            })
            .collect();
        return match scoped.len() {
            1 => Ok(scoped[0].internal_bill_id.clone()),
            0 => Err(ErpError::NotFound(format!(
                "vendor bill '{trimmed}' for vendor '{v}' not found"
            ))),
            _ => Err(ErpError::Validation(format!(
                "ambiguous bill reference '{trimmed}' for vendor '{v}' matches {} bills; pass internal_bill_id",
                scoped.len()
            ))),
        };
    }

    // 3. Unscoped lookup by short bill_id / printed_reference (only if unambiguous across vendors).
    let by_short: Vec<_> = all
        .iter()
        .filter(|b| b.bill_id == trimmed || b.printed_reference == trimmed)
        .collect();
    match by_short.len() {
        1 => Ok(by_short[0].internal_bill_id.clone()),
        0 => Err(ErpError::NotFound(format!("vendor bill '{trimmed}' not found"))),
        _ => Err(ErpError::Validation(format!(
            "ambiguous vendor bill reference '{trimmed}' matches {} vendors; specify vendor_id or internal_bill_id",
            by_short.len()
        ))),
    }
}

pub fn company_party_info(ws: &BooksWorkspace) -> PartyTaxInfo {
    let m = ws.meta();
    PartyTaxInfo {
        legal_name: m.legal_name.clone(),
        tax_id: m.tax_id.clone().unwrap_or_else(|| "00-0000000".to_string()),
        country_iso2: m.country_iso2.clone(),
        postal_code: m.postal_code.clone().unwrap_or_default(),
        state: m.state.clone().unwrap_or_default(),
        city: m.city.clone().unwrap_or_default(),
        street: m.street.clone().unwrap_or_default(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

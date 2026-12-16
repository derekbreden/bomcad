use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Actor, DimensionTags, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, InvoiceKind, JournalEntry, JournalLine, LotId, PartId,
    PartyTaxInfo, PlantId, Qty, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, UnitCost,
    VendorId, accounts,
};
use bomcad_finance::{
    AgingBucket, ApPaymentRequest, SubledgerDistributionLine, SubledgerKind,
    SubledgerSettlementPosting,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
    ValuationMethod,
};
use bomcad_master::{
    ItemRecord, ListQuery, MasterStore, PlantRecord, PoLineRecord, PurchaseOrderRecord,
    PurchaseOrderStatus, VendorRecord,
};
use bomcad_platform_db::TenantDb;

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, load_accounts_catalog, require_active_account,
    resolve_account_in_catalog,
};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, DEFAULT_PLANT, DEFAULT_STORAGE_LOCATION, date_to_utc,
    de_decimal_flex, de_opt_decimal_flex, de_opt_unit_flex, de_unit_flex, round_ccy,
};
use crate::vault::{BooksWorkspace, attachment_id_from_sha256, sha256_hex};

fn default_unit_ea() -> Unit {
    Unit::Ea
}

/// Single line item on a multi-line Purchase Order preserving up to 6-decimal-place `unit_cost`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLineInput {
    pub part_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    /// Unit cost preserving up to 6 decimal places (e.g. `$1.333333/in` bar stock).
    #[serde(alias = "unit_price", deserialize_with = "de_decimal_flex")]
    pub unit_cost: Decimal,
    #[serde(default = "default_unit_ea", deserialize_with = "de_unit_flex")]
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_no: Option<u32>,
}

/// Persisted line item inside a [`BooksPurchaseOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksPoLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(default = "default_unit_ea")]
    pub unit: Unit,
    /// Preserves up to 6 decimal places.
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
}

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<BooksPoLine>,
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

/// Extended v2 Purchase Order request accepting BOTH legacy single-part payloads AND multi-line
/// `lines: Vec<PoLineInput>` with 6-decimal `unit_cost` and engineering `unit`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePoV2Request {
    pub po_id: String,
    pub date: NaiveDate,
    #[serde(default = "default_vendor_id")]
    pub vendor_id: String,
    #[serde(default = "default_vendor_name")]
    pub vendor_name: String,
    #[serde(default)]
    pub part_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub quantity: Option<Decimal>,
    #[serde(default, alias = "unit_cost", deserialize_with = "de_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_unit_flex")]
    pub unit: Option<Unit>,
    #[serde(default)]
    pub lines: Vec<PoLineInput>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v3 Purchase Order request adding optional explicit `expected_date` (which alone
/// populates `vendor_promise_date` on `MasterStore::PurchaseOrderRecord` — never stamping order date).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePoV3Request {
    pub po_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_date: Option<NaiveDate>,
    #[serde(default = "default_vendor_id")]
    pub vendor_id: String,
    #[serde(default = "default_vendor_name")]
    pub vendor_name: String,
    #[serde(default)]
    pub part_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub quantity: Option<Decimal>,
    #[serde(default, alias = "unit_cost", deserialize_with = "de_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_unit_flex")]
    pub unit: Option<Unit>,
    #[serde(default)]
    pub lines: Vec<PoLineInput>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreatePoV2Request> for CreatePoV3Request {
    fn from(r: CreatePoV2Request) -> Self {
        Self {
            po_id: r.po_id,
            date: r.date,
            expected_date: None,
            vendor_id: r.vendor_id,
            vendor_name: r.vendor_name,
            part_id: r.part_id,
            description: r.description,
            quantity: r.quantity,
            unit_price: r.unit_price,
            unit: r.unit,
            lines: r.lines,
            sign_off: r.sign_off,
        }
    }
}

impl From<CreatePoRequest> for CreatePoV3Request {
    fn from(r: CreatePoRequest) -> Self {
        CreatePoV2Request::from(r).into()
    }
}

impl From<CreatePoRequest> for CreatePoV2Request {
    fn from(r: CreatePoRequest) -> Self {
        Self {
            po_id: r.po_id,
            date: r.date,
            vendor_id: r.vendor_id,
            vendor_name: r.vendor_name,
            part_id: r.part_id,
            description: r.description,
            quantity: Some(r.quantity),
            unit_price: Some(r.unit_price),
            unit: None,
            lines: Vec::new(),
            sign_off: r.sign_off,
        }
    }
}

fn default_vendor_id() -> String {
    "V-SUPPLIER".to_string()
}

fn default_vendor_name() -> String {
    "Primary Supplier".to_string()
}

/// Freight, customs brokerage, duty, or tariff charge capitalized into `1300` FIFO inventory layers
/// on PO goods receipt (`2110` GR/IR Clearing by default so vendor freight/tariff bills clear `2110`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostChargeInput {
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_account: Option<String>,
    /// Allocation basis across receipt lines: `"value"` (default) or `"quantity"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation_method: Option<String>,
}

/// Single line received in a multi-line PO receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivePoLineInput {
    pub part_id: String,
    pub lot_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(default, alias = "unit_price", deserialize_with = "de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_unit_flex")]
    pub unit: Option<Unit>,
}

/// Persisted per-line receipt detail including allocated landed cost and 6-dp FIFO unit cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksGoodsReceiptLine {
    pub part_id: PartId,
    pub lot_id: LotId,
    #[serde(default = "default_unit_ea")]
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub goods_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_landed_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub effective_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    pub stock_event_id: String,
    pub journal_entry_id: String,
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
    #[serde(default, with = "rust_decimal::serde::str")]
    pub goods_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub landed_cost_total: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<BooksGoodsReceiptLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_journal_entry_ids: Vec<String>,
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

/// Extended v2 PO goods receipt request supporting BOTH legacy single-part receipts AND multi-line
/// 6-dp receipts with capitalized `landed_cost_charges`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivePoV2Request {
    pub receipt_id: String,
    pub po_id: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub lot_id: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub quantity: Option<Decimal>,
    #[serde(default, alias = "unit_price", deserialize_with = "de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_unit_flex")]
    pub unit: Option<Unit>,
    #[serde(default)]
    pub lines: Vec<ReceivePoLineInput>,
    #[serde(default)]
    pub landed_cost_charges: Vec<LandedCostChargeInput>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<ReceivePoRequest> for ReceivePoV2Request {
    fn from(r: ReceivePoRequest) -> Self {
        Self {
            receipt_id: r.receipt_id,
            po_id: r.po_id,
            date: r.date,
            lot_id: r.lot_id,
            quantity: Some(r.quantity),
            unit_cost: r.unit_cost,
            unit: None,
            lines: Vec::new(),
            landed_cost_charges: Vec::new(),
            sign_off: r.sign_off,
        }
    }
}

/// Single distribution line on a multi-line vendor bill (positive = debit, negative = credit/rebate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillLineInput {
    #[serde(alias = "account")]
    pub account_code: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<BillLineInput>,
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
    /// Optional offset account (defaults to `2110` GR/IR when `receipt_id` is set, else resolved
    /// semantically from the active tenant's CoA by profile/role — e.g. `6280` Farm Supplies on
    /// `ag_farm`, never SMB code `6320` Commodity Checkoff Fees).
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

/// Extended v2 vendor bill request supporting BOTH legacy single-`offset_account` payloads AND
/// multi-line `lines: Vec<BillLineInput>` (with optional per-line `dimensions`) under ONE vendor
/// invoice number, plus automatic `2110` GR/IR -> `5100` PPV variance sweep on receipt match.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordBillV2Request {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_account: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub lines: Vec<BillLineInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    /// When true and matching a receipt where `amount < remaining GR/IR`, sweeps the remaining
    /// GR/IR residual to `5100 Purchase Price Variance` so `2110` clears to `0.00`.
    #[serde(default)]
    pub final_receipt_match: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordBillRequest> for RecordBillV2Request {
    fn from(r: RecordBillRequest) -> Self {
        Self {
            bill_id: r.bill_id,
            date: r.date,
            due_date: r.due_date,
            vendor_id: r.vendor_id,
            vendor_name: r.vendor_name,
            printed_reference: r.printed_reference,
            receipt_id: r.receipt_id,
            offset_account: r.offset_account,
            description: r.description,
            amount: Some(r.amount),
            lines: Vec::new(),
            dimensions: None,
            final_receipt_match: false,
            attachment_id: r.attachment_id,
            sign_off: r.sign_off,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct VendorBillSubmission {
    #[serde(flatten)]
    bill: RecordBillV2Request,
    original_invoice: Option<OriginalInvoiceUpload>,
}

#[derive(Deserialize)]
struct OriginalInvoiceUpload {
    filename: String,
    content_base64: String,
}

struct OriginalInvoice {
    filename: String,
    media_type: &'static str,
    bytes: Vec<u8>,
    attachment_id: String,
}

impl OriginalInvoice {
    fn decode(upload: OriginalInvoiceUpload) -> ErpResult<Self> {
        const MAX_BOOKS_REQUEST_BYTES: usize = 16 * 1024 * 1024;
        let encoded = upload.content_base64.trim();
        if encoded.len() >= MAX_BOOKS_REQUEST_BYTES {
            return Err(ErpError::Validation(
                "The invoice file is too large. Choose a smaller PDF or photo.".into(),
            ));
        }
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| ErpError::Validation("The invoice file could not be read.".into()))?;
        let media_type = invoice_media_type(&bytes).ok_or_else(|| {
            ErpError::Validation("Choose a PDF or a supported photo of the invoice.".into())
        })?;
        let attachment_id = attachment_id_from_sha256(&sha256_hex(&bytes));
        Ok(Self {
            filename: upload.filename,
            media_type,
            bytes,
            attachment_id,
        })
    }

    fn store(&self, ws: &BooksWorkspace) -> ErpResult<()> {
        ws.store_attachment(&self.filename, self.media_type, &self.bytes)?;
        Ok(())
    }
}

fn invoice_media_type(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(32)];
    let media_type = if head.starts_with(b"%PDF-") {
        "application/pdf"
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if head.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        "image/gif"
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if head.starts_with(b"BM") {
        "image/bmp"
    } else if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
        .iter()
        .any(|magic| head.starts_with(*magic))
    {
        "image/tiff"
    } else if head.get(4..8) == Some(b"ftyp") {
        match head.get(8..12) {
            Some(b"avif" | b"avis") => "image/avif",
            Some(b"heic" | b"heix" | b"hevc" | b"hevx") => "image/heic",
            Some(b"mif1" | b"msf1" | b"heif") => "image/heif",
            _ => return None,
        }
    } else {
        return None;
    };
    Some(media_type)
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

/// Extended v2 bill payment request optionally linking a check-register entry (`books.check_written`)
/// when `issue_check == true` or `payment_method == Some("check")`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayBillV2Request {
    pub payment_id: String,
    pub bill_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    pub pay_from_account: String,
    #[serde(default)]
    pub reference: String,
    /// Optional payment method (`"check"`, `"ach"`, `"wire"`, `"card"`). When `"check"`, also records
    /// a linked entry in the Check Register ready for voucher check PDF printing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<String>,
    #[serde(default)]
    pub issue_check: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<PayBillRequest> for PayBillV2Request {
    fn from(r: PayBillRequest) -> Self {
        Self {
            payment_id: r.payment_id,
            bill_id: r.bill_id,
            vendor_id: r.vendor_id,
            date: r.date,
            amount: r.amount,
            pay_from_account: r.pay_from_account,
            reference: r.reference,
            payment_method: None,
            issue_check: false,
            check_number: None,
            sign_off: r.sign_off,
        }
    }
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lines: Vec<BillLineInput>,
}

/// Creates a single-line or multi-line purchase order in the private vault preserving up to
/// 6 decimal places on `unit_cost` (e.g. `$1.333333/in`). Idempotent by `po_id`.
pub fn create_purchase_order(
    ws: &BooksWorkspace,
    req: impl Into<CreatePoV2Request>,
) -> ErpResult<BooksPurchaseOrder> {
    create_purchase_order_v3(ws, req.into().into())
}

fn is_po_blocked_material_status(raw: &str) -> bool {
    let trimmed = raw.trim();
    let norm_full = trimmed.to_ascii_lowercase();
    let leading_code = trimmed
        .split(|c: char| c.is_whitespace() || c == '-' || c == '—' || c == ':')
        .next()
        .unwrap_or("")
        .trim();
    matches!(leading_code, "01" | "04")
        || matches!(norm_full.as_str(), "obsolete" | "blocked")
        || norm_full.contains("blocked for proc")
        || norm_full.contains("procurement block")
}

/// Extended v3 Purchase Order creation supporting explicit optional `expected_date`.
pub fn create_purchase_order_v3(
    ws: &BooksWorkspace,
    req: CreatePoV3Request,
) -> ErpResult<BooksPurchaseOrder> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.po.create")?;
    let po_id = req.po_id.trim();
    if po_id.is_empty() {
        return Err(ErpError::Validation("po_id must not be empty".into()));
    }

    let ccy = ws.currency();
    let normalized_lines: Vec<BooksPoLine> = if !req.lines.is_empty() {
        let mut out = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.iter().enumerate() {
            let pid = line.part_id.trim();
            if pid.is_empty() {
                return Err(ErpError::Validation(format!(
                    "PO '{}' line {} part_id must not be empty",
                    po_id,
                    idx + 1
                )));
            }
            if line.quantity <= Decimal::ZERO || line.unit_cost <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{}' line {} quantity and unit_cost must be positive",
                    po_id,
                    idx + 1
                )));
            }
            let uc = UnitCost::new(line.unit_cost, ccy).amount();
            let lt = round_ccy(line.quantity * uc, ccy);
            out.push(BooksPoLine {
                line_no: line.line_no.unwrap_or((idx + 1) as u32),
                part_id: PartId::new(pid),
                description: if line.description.trim().is_empty() {
                    format!("Purchase {} ({})", pid, po_id)
                } else {
                    line.description.trim().to_string()
                },
                quantity: line.quantity,
                unit: line.unit,
                unit_cost: uc,
                line_total: lt,
                received_qty: Decimal::ZERO,
            });
        }
        out
    } else {
        if req.part_id.trim().is_empty() {
            return Err(ErpError::Validation("part_id must not be empty".into()));
        }
        let qty = req.quantity.unwrap_or(Decimal::ZERO);
        let raw_price = req.unit_price.unwrap_or(Decimal::ZERO);
        if qty <= Decimal::ZERO || raw_price <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "PO quantity and unit_price must be positive".into(),
            ));
        }
        let uc = UnitCost::new(raw_price, ccy).amount();
        let lt = round_ccy(qty * uc, ccy);
        let pid = req.part_id.trim();
        vec![BooksPoLine {
            line_no: 1,
            part_id: PartId::new(pid),
            description: if req.description.trim().is_empty() {
                format!("Purchase {} ({})", pid, po_id)
            } else {
                req.description.trim().to_string()
            },
            quantity: qty,
            unit: req.unit.unwrap_or(Unit::Ea),
            unit_cost: uc,
            line_total: lt,
            received_qty: Decimal::ZERO,
        }]
    };

    // Enforce SAP MMSTA / item material_status procurement blocks (`01` or `04`) against MasterStore.
    if let Some(tenant_db) = ws.tenant_db() {
        tenant_db.with_reader(|conn| {
            let default_plant_id = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    company: Some(ws.company().as_str().to_string()),
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            )
            .ok()
            .and_then(|mut p| {
                p.items
                    .sort_by(|a, b| a.data.plant_id.as_str().cmp(b.data.plant_id.as_str()));
                p.items.into_iter().next()
            })
            .map(|p| p.data.plant_id.as_str().to_string());

            for line in &normalized_lines {
                let pid = line.part_id.as_str().trim();
                if pid.is_empty() {
                    continue;
                }
                if let Ok(Some(stored_item)) = MasterStore::get::<ItemRecord>(conn, pid) {
                    let item = &stored_item.data;
                    let item_status = item
                        .material_status
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| is_po_blocked_material_status(s));
                    let plant_status = default_plant_id
                        .as_deref()
                        .and_then(|pl| item.plant_mrp.get(pl))
                        .and_then(|pm| pm.material_status.as_deref())
                        .map(str::trim)
                        .filter(|s| is_po_blocked_material_status(s))
                        .or_else(|| {
                            item.plant_mrp.values().find_map(|pm| {
                                pm.material_status
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| is_po_blocked_material_status(s))
                            })
                        });

                    if let Some(code) = item_status.or(plant_status) {
                        let desc = match code.trim().to_ascii_lowercase().as_str() {
                            "01" => "01 (Blocked for procurement / warehouse)",
                            "04" => "04 (Blocked for all procurement & production)",
                            "obsolete" => "obsolete (Discontinued / blocked for procurement)",
                            "blocked" => "blocked (Blocked for procurement)",
                            _ => code,
                        };
                        return Err(ErpError::Validation(format!(
                            "MATERIAL_STATUS_BLOCKED: Part '{pid}' has material status {desc} and cannot be ordered on Purchase Order '{po_id}'"
                        )));
                    }
                }
            }
            Ok(())
        })?;
    }

    let existing = list_purchase_orders(ws)?;
    if let Some(found) = existing.into_iter().find(|p| p.po_id == po_id) {
        sync_po_to_master(ws, &found, req.expected_date);
        return Ok(found);
    }

    let total: Decimal = normalized_lines.iter().map(|l| l.line_total).sum();
    let total_qty: Decimal = normalized_lines.iter().map(|l| l.quantity).sum();
    let first = &normalized_lines[0];
    let po = BooksPurchaseOrder {
        po_id: po_id.to_string(),
        date: req.date,
        vendor_id: req.vendor_id.trim().to_string(),
        vendor_name: req.vendor_name.trim().to_string(),
        part_id: first.part_id.clone(),
        description: if !req.description.trim().is_empty() {
            req.description.trim().to_string()
        } else if normalized_lines.len() == 1 {
            first.description.clone()
        } else {
            format!("Multi-line PO {} ({} lines)", po_id, normalized_lines.len())
        },
        quantity: total_qty,
        unit_price: first.unit_cost,
        total_amount: total,
        received_qty: Decimal::ZERO,
        status: "open".to_string(),
        lines: normalized_lines,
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
    sync_po_to_master(ws, &po, req.expected_date);
    Ok(po)
}

/// Mirrors a Books purchase order (and live received quantities / status) into `MasterStore`
/// whenever the workspace is mounted on a canonical v2 `TenantDb`, so MD04 / MD07 and purchasing
/// views immediately see every Books PO as live supply.
fn sync_po_to_master(
    ws: &BooksWorkspace,
    po: &BooksPurchaseOrder,
    expected_date: Option<NaiveDate>,
) {
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
    let _ = tenant_db.with_writer_tx(|tx| {
        if let Some(existing) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.po_id)? {
            let mut updated = existing.data;
            let mut changed = false;
            if let Some(exp) = expected_date {
                if updated.expected_date.is_none() {
                    updated.expected_date = Some(exp);
                    changed = true;
                }
                for ml in &mut updated.lines {
                    if ml.vendor_promise_date.is_none() {
                        ml.vendor_promise_date = Some(exp);
                        changed = true;
                    }
                }
            }
            if changed {
                let _ = MasterStore::update(tx, &updated, existing.version)?;
            }
        } else {
            let status = match po.status.as_str() {
                "draft" => PurchaseOrderStatus::Draft,
                "received" => PurchaseOrderStatus::Received,
                "partially_received" => PurchaseOrderStatus::PartiallyReceived,
                "closed" => PurchaseOrderStatus::Closed,
                "cancelled" => PurchaseOrderStatus::Cancelled,
                _ => PurchaseOrderStatus::Issued,
            };
            let mut plant_items = MasterStore::list::<PlantRecord>(
                tx,
                &ListQuery {
                    company: Some(ws.company().as_str().to_string()),
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            )?
            .items;
            plant_items.sort_by(|a, b| a.data.plant_id.as_str().cmp(b.data.plant_id.as_str()));
            let plant_id = plant_items
                .into_iter()
                .next()
                .map(|p| p.data.plant_id)
                .unwrap_or_else(|| PlantId::new(DEFAULT_PLANT));

            let lines: Vec<PoLineRecord> = if po.lines.is_empty() {
                vec![PoLineRecord {
                    line_no: 1,
                    item_id: po.part_id.clone(),
                    description: po.description.clone(),
                    unit_cost: po.unit_price,
                    unit: Unit::Ea,
                    qty_ordered: po.quantity,
                    qty_received: po.received_qty,
                    require_mtr_cert: false,
                    item_category: "stock".to_string(),
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: expected_date,
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                    vendor_confirmed_date: None,
                }]
            } else {
                po.lines
                    .iter()
                    .map(|l| PoLineRecord {
                        line_no: l.line_no,
                        item_id: l.part_id.clone(),
                        description: l.description.clone(),
                        unit_cost: l.unit_cost,
                        unit: l.unit,
                        qty_ordered: l.quantity,
                        qty_received: l.received_qty,
                        require_mtr_cert: false,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: expected_date,
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: None,
                    })
                    .collect()
            };

            let vendor_str = if po.vendor_id.trim().is_empty() {
                "V-SUPPLIER"
            } else {
                po.vendor_id.trim()
            };
            let rec = PurchaseOrderRecord {
                id: po.po_id.clone(),
                company: ws.company().clone(),
                plant_id,
                vendor_id: VendorId::new(vendor_str),
                order_date: po.date,
                expected_date,
                currency: ws.currency(),
                is_subcontract: false,
                parent_wo_id: None,
                status,
                lines,
                landed_cost_charges: Vec::new(),
                required_date: None,
                vendor_confirmed_date: None,
                vendor_ack_status: None,
                carrier: None,
                tracking_number: None,
                expedite_notes: Vec::new(),
            };
            let _ = MasterStore::create(tx, &rec)?;
        }
        Ok(())
    });
}

/// Lists all purchase orders merging EventStore `books_po` records with `MasterStore::PurchaseOrderRecord`
/// (from Operations Purchasing / Shortage POs) deduplicated by `po_id`, with live received quantities
/// reconciled across both Books `books.po_received` events and Operations receipts.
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
            if !rec.lines.is_empty() {
                for rl in &rec.lines {
                    po.received_qty += rl.quantity;
                    if let Some(pl) = po.lines.iter_mut().find(|l| l.part_id == rl.part_id) {
                        pl.received_qty += rl.quantity;
                    }
                }
            } else {
                po.received_qty += rec.quantity;
                if let Some(pl) = po.lines.iter_mut().find(|l| l.part_id == rec.part_id) {
                    pl.received_qty += rec.quantity;
                }
            }
            if po.received_qty >= po.quantity {
                po.status = "received".to_string();
            } else if po.received_qty > Decimal::ZERO {
                po.status = "partially_received".to_string();
            }
        }
    }

    if let Some(tenant_db) = ws.tenant_db() {
        let ccy = ws.currency();
        let query = ListQuery {
            company: Some(ws.company().as_str().to_string()),
            include_archived: false,
            limit: Some(2_000),
            ..Default::default()
        };
        let master_data = tenant_db.with_reader(|conn| {
            let pos = MasterStore::list::<PurchaseOrderRecord>(conn, &query)
                .map(|p| p.items)
                .unwrap_or_default();
            let vendors = MasterStore::list::<VendorRecord>(conn, &query)
                .map(|v| v.items)
                .unwrap_or_default();
            Ok((pos, vendors))
        });
        if let Ok((master_pos, master_vendors)) = master_data {
            let mut vendor_names: BTreeMap<String, String> = BTreeMap::new();
            for v in master_vendors {
                let name = v.data.name.trim().to_string();
                if !name.is_empty() {
                    vendor_names.insert(v.data.id.as_str().trim().to_string(), name.clone());
                    if !v.data.code.trim().is_empty() {
                        vendor_names
                            .entry(v.data.code.trim().to_string())
                            .or_insert(name);
                    }
                }
            }

            let map_master_status = |st: PurchaseOrderStatus, qty: Decimal, rec_qty: Decimal| -> String {
                match st {
                    PurchaseOrderStatus::Draft => "draft".to_string(),
                    PurchaseOrderStatus::Cancelled => "cancelled".to_string(),
                    PurchaseOrderStatus::Closed => "closed".to_string(),
                    PurchaseOrderStatus::Received => "received".to_string(),
                    _ if qty > Decimal::ZERO && rec_qty >= qty => "received".to_string(),
                    PurchaseOrderStatus::PartiallyReceived => "partially_received".to_string(),
                    _ if rec_qty > Decimal::ZERO => "partially_received".to_string(),
                    _ => "open".to_string(),
                }
            };

            for stored in master_pos {
                let mpo = stored.data;
                if let Some(existing) = map.get_mut(&mpo.id) {
                    if (existing.vendor_name.trim().is_empty()
                        || existing.vendor_name.trim() == existing.vendor_id.trim())
                        && let Some(vn) = vendor_names.get(mpo.vendor_id.as_str().trim())
                    {
                        existing.vendor_name = vn.clone();
                    }
                    if !mpo.lines.is_empty() {
                        let mut master_rec_sum = Decimal::ZERO;
                        for ml in &mpo.lines {
                            master_rec_sum += ml.qty_received;
                            let match_idx = existing
                                .lines
                                .iter()
                                .position(|l| l.line_no == ml.line_no)
                                .or_else(|| {
                                    existing.lines.iter().position(|l| l.part_id == ml.item_id)
                                });
                            if let Some(idx) = match_idx {
                                existing.lines[idx].received_qty = ml.qty_received;
                            }
                        }
                        existing.received_qty = master_rec_sum;
                    }
                    existing.status =
                        map_master_status(mpo.status, existing.quantity, existing.received_qty);
                } else {
                    let vid = mpo.vendor_id.as_str().trim().to_string();
                    let vname = vendor_names
                        .get(&vid)
                        .cloned()
                        .unwrap_or_else(|| vid.clone());

                    let lines: Vec<BooksPoLine> = mpo
                        .lines
                        .iter()
                        .map(|ml| {
                            let line_total = round_ccy(ml.qty_ordered * ml.unit_cost, ccy);
                            BooksPoLine {
                                line_no: ml.line_no,
                                part_id: ml.item_id.clone(),
                                description: if ml.description.trim().is_empty() {
                                    format!("Purchase {} ({})", ml.item_id.as_str(), mpo.id)
                                } else {
                                    ml.description.trim().to_string()
                                },
                                quantity: ml.qty_ordered,
                                unit: ml.unit,
                                unit_cost: ml.unit_cost,
                                line_total,
                                received_qty: ml.qty_received,
                            }
                        })
                        .collect();

                    let total_qty: Decimal = lines.iter().map(|l| l.quantity).sum();
                    let total_amount: Decimal = lines.iter().map(|l| l.line_total).sum();
                    let total_rec: Decimal = lines.iter().map(|l| l.received_qty).sum();

                    let (part_id, unit_price, description) = if let Some(first) = lines.first() {
                        let desc = if lines.len() == 1 {
                            first.description.clone()
                        } else {
                            format!("Multi-line PO {} ({} lines)", mpo.id, lines.len())
                        };
                        (first.part_id.clone(), first.unit_cost, desc)
                    } else {
                        (
                            PartId::new("PO-ITEM"),
                            Decimal::ZERO,
                            format!("Purchase Order {}", mpo.id),
                        )
                    };

                    let status = map_master_status(mpo.status, total_qty, total_rec);
                    map.insert(
                        mpo.id.clone(),
                        BooksPurchaseOrder {
                            po_id: mpo.id,
                            date: mpo.order_date,
                            vendor_id: vid,
                            vendor_name: vname,
                            part_id,
                            description,
                            quantity: total_qty,
                            unit_price,
                            total_amount,
                            received_qty: total_rec,
                            status,
                            lines,
                        },
                    );
                }
            }
        }
    }

    Ok(map.into_values().collect())
}

/// Freight is allocated against the original procurement receipt, not a bill or a Books receipt.
#[derive(Deserialize, Serialize)]
pub(crate) struct LandedCostReceipt {
    gr_id: String,
    po_id: String,
    receipt_date: NaiveDate,
    plant: PlantId,
    lines: Vec<LandedCostReceiptLine>,
}

#[derive(Deserialize, Serialize)]
struct LandedCostReceiptLine {
    part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    quantity_received: Decimal,
    unit: Unit,
    extended_value: bomcad_erp_core::Money,
    storage_location: Option<String>,
}

pub(crate) fn list_landed_cost_receipts(
    ws: &BooksWorkspace,
    actor: &bomcad_erp_core::Actor,
) -> ErpResult<Vec<LandedCostReceipt>> {
    #[derive(Deserialize)]
    struct Received {
        receipt: LandedCostReceipt,
    }
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("po".to_string()),
        event_type: Some("po.received".to_string()),
        ..Default::default()
    })?;
    let mut receipts = Vec::new();
    for event in events {
        let Received { receipt } = serde_json::from_value(event.payload)?;
        if actor.can_access_scope(ws.company(), Some(&receipt.plant)) {
            receipts.push(receipt);
        }
    }
    Ok(receipts)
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

/// Receives single-line or multi-line inventory against a PO via canonical `LedgerService::post_movement`
/// (101 FIFO lot receipt), preserving 6-decimal `unit_cost` and capitalizing optional landed cost
/// charges (freight, customs brokerage, duties, tariffs) into `1300` FIFO layers against `2110` GR/IR.
/// Idempotent by `receipt_id`.
pub fn receive_purchase_order(
    ws: &BooksWorkspace,
    req: impl Into<ReceivePoV2Request>,
) -> ErpResult<BooksGoodsReceipt> {
    let req = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.po.receive")?;
    let receipt_id = req.receipt_id.trim();
    if receipt_id.is_empty() {
        return Err(ErpError::Validation("receipt_id must not be empty".into()));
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

    let master_po: Option<PurchaseOrderRecord> = if let Some(tenant_db) = ws.tenant_db() {
        tenant_db
            .with_reader(|conn| {
                Ok(MasterStore::get::<PurchaseOrderRecord>(conn, &po.po_id)?.map(|m| m.data))
            })
            .unwrap_or(None)
    } else {
        None
    };

    if po.status.eq_ignore_ascii_case("draft")
        || master_po
            .as_ref()
            .is_some_and(|m| m.status == PurchaseOrderStatus::Draft)
    {
        return Err(ErpError::Validation(format!(
            "Cannot receive unapproved Draft PO '{}' — issue/approve it first",
            po.po_id
        )));
    }
    if po.status.eq_ignore_ascii_case("cancelled")
        || master_po
            .as_ref()
            .is_some_and(|m| m.status == PurchaseOrderStatus::Cancelled)
    {
        return Err(ErpError::Validation(format!(
            "Cannot receive cancelled PO '{}'",
            po.po_id
        )));
    }
    if po.status.eq_ignore_ascii_case("closed")
        || master_po
            .as_ref()
            .is_some_and(|m| m.status == PurchaseOrderStatus::Closed)
    {
        return Err(ErpError::Validation(format!(
            "Cannot receive closed PO '{}'",
            po.po_id
        )));
    }

    let ccy = ws.currency();
    let catalog = load_accounts_catalog(ws)?;

    // Build normalized receipt lines (multi-line OR legacy single-part).
    struct PendingRecLine {
        part_id: PartId,
        lot_id: LotId,
        unit: Unit,
        qty: Decimal,
        goods_unit_cost: Decimal,
        goods_total: Decimal,
    }
    let mut pending: Vec<PendingRecLine> = Vec::new();
    if !req.lines.is_empty() {
        for (idx, rl) in req.lines.iter().enumerate() {
            let pid_str = rl.part_id.trim();
            let lot_str = rl.lot_id.trim();
            if pid_str.is_empty() || lot_str.is_empty() {
                return Err(ErpError::Validation(format!(
                    "receipt '{}' line {} requires non-empty part_id and lot_id",
                    receipt_id,
                    idx + 1
                )));
            }
            if rl.quantity <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "receipt '{}' line {} quantity must be positive",
                    receipt_id,
                    idx + 1
                )));
            }
            let po_line = po.lines.iter().find(|l| l.part_id.as_str() == pid_str);
            let raw_uc = rl
                .unit_cost
                .or_else(|| po_line.map(|l| l.unit_cost))
                .unwrap_or(po.unit_price);
            let goods_uc = UnitCost::new(raw_uc, ccy).amount();
            if goods_uc <= Decimal::ZERO {
                return Err(ErpError::Validation("unit_cost must be positive".into()));
            }
            let unit = rl
                .unit
                .or_else(|| po_line.map(|l| l.unit))
                .unwrap_or(Unit::Ea);
            let goods_total = round_ccy(rl.quantity * goods_uc, ccy);
            pending.push(PendingRecLine {
                part_id: PartId::new(pid_str),
                lot_id: LotId::new(lot_str),
                unit,
                qty: rl.quantity,
                goods_unit_cost: goods_uc,
                goods_total,
            });
        }
    } else {
        if req.lot_id.trim().is_empty() {
            return Err(ErpError::Validation("lot_id must not be empty".into()));
        }
        let qty = req.quantity.unwrap_or(Decimal::ZERO);
        if qty <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "receive quantity must be positive".into(),
            ));
        }
        let default_unit = po.lines.first().map(|l| l.unit).unwrap_or(Unit::Ea);
        let raw_uc = req.unit_cost.unwrap_or(po.unit_price);
        let goods_uc = UnitCost::new(raw_uc, ccy).amount();
        if goods_uc <= Decimal::ZERO {
            return Err(ErpError::Validation("unit_cost must be positive".into()));
        }
        let goods_total = round_ccy(qty * goods_uc, ccy);
        pending.push(PendingRecLine {
            part_id: po.part_id.clone(),
            lot_id: LotId::new(req.lot_id.trim()),
            unit: req.unit.unwrap_or(default_unit),
            qty,
            goods_unit_cost: goods_uc,
            goods_total,
        });
    }

    // Validate requested receipt quantities against true remaining open quantity before posting
    // any stock movement or GL entry (authoritative cumulative total from MasterStore when present,
    // falling back to Books receipts only on standalone vaults without a MasterStore PO).
    let mut req_qty_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut req_total_qty = Decimal::ZERO;
    for p in &pending {
        *req_qty_by_part
            .entry(p.part_id.clone())
            .or_insert(Decimal::ZERO) += p.qty;
        req_total_qty += p.qty;
    }
    if let Some(ref mpo) = master_po {
        if !mpo.lines.is_empty() {
            for (part_id, req_qty) in &req_qty_by_part {
                let mut matched_any = false;
                let mut ordered = Decimal::ZERO;
                let mut received = Decimal::ZERO;
                for ml in mpo.lines.iter().filter(|l| &l.item_id == part_id) {
                    matched_any = true;
                    ordered += ml.qty_ordered;
                    received += ml.qty_received;
                }
                if !matched_any {
                    return Err(ErpError::Validation(format!(
                        "Part '{}' is not on Purchase Order '{}'",
                        part_id.as_str(),
                        po.po_id
                    )));
                }
                let open = (ordered - received).max(Decimal::ZERO);
                if *req_qty > open {
                    return Err(ErpError::Validation(format!(
                        "Cannot receive {} of part '{}' on Purchase Order '{}': only {} remaining open (ordered {}, already received {})",
                        req_qty.normalize(),
                        part_id.as_str(),
                        po.po_id,
                        open.normalize(),
                        ordered.normalize(),
                        received.normalize()
                    )));
                }
            }
        } else {
            let open = (po.quantity - po.received_qty).max(Decimal::ZERO);
            if req_total_qty > open {
                return Err(ErpError::Validation(format!(
                    "Cannot receive {} on Purchase Order '{}': only {} remaining open",
                    req_total_qty.normalize(),
                    po.po_id,
                    open.normalize()
                )));
            }
        }
    } else if !po.lines.is_empty() {
        for (part_id, req_qty) in &req_qty_by_part {
            let mut matched_any = false;
            let mut ordered = Decimal::ZERO;
            let mut received = Decimal::ZERO;
            for pl in po.lines.iter().filter(|l| &l.part_id == part_id) {
                matched_any = true;
                ordered += pl.quantity;
                received += pl.received_qty;
            }
            if !matched_any {
                return Err(ErpError::Validation(format!(
                    "Part '{}' is not on Purchase Order '{}'",
                    part_id.as_str(),
                    po.po_id
                )));
            }
            let open = (ordered - received).max(Decimal::ZERO);
            if *req_qty > open {
                return Err(ErpError::Validation(format!(
                    "Cannot receive {} of part '{}' on Purchase Order '{}': only {} remaining open (ordered {}, already received {})",
                    req_qty.normalize(),
                    part_id.as_str(),
                    po.po_id,
                    open.normalize(),
                    ordered.normalize(),
                    received.normalize()
                )));
            }
        }
    } else {
        let open = (po.quantity - po.received_qty).max(Decimal::ZERO);
        if req_total_qty > open {
            return Err(ErpError::Validation(format!(
                "Cannot receive {} on Purchase Order '{}': only {} remaining open",
                req_total_qty.normalize(),
                po.po_id,
                open.normalize()
            )));
        }
    }

    // Validate & total landed cost charges (freight/brokerage/tariffs).
    let mut landed_cost_total = Decimal::ZERO;
    let mut custom_clearing_reclasses: Vec<(AccountCode, Decimal, String)> = Vec::new();
    let mut allocate_by_qty = false;
    for ch in &req.landed_cost_charges {
        let amt = round_ccy(ch.amount, ccy);
        if amt <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "landed cost charge '{}' must have positive amount",
                ch.description
            )));
        }
        if ch
            .allocation_method
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("quantity") || m.eq_ignore_ascii_case("qty"))
        {
            allocate_by_qty = true;
        }
        if let Some(clr) = ch
            .clearing_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != accounts::GR_IR_CLEARING)
        {
            let acct = require_active_account(&catalog, clr)?;
            custom_clearing_reclasses.push((acct.code, amt, ch.description.trim().to_string()));
        }
        landed_cost_total += amt;
    }

    let total_goods_val: Decimal = pending.iter().map(|p| p.goods_total).sum();
    let total_qty_weight: Decimal = pending.iter().map(|p| p.qty).sum();
    let denom = if allocate_by_qty {
        total_qty_weight
    } else {
        total_goods_val
    };

    // Pro-rata allocate landed costs across lines with exact last-line penny absorption.
    let mut allocated_landed: Vec<Decimal> = vec![Decimal::ZERO; pending.len()];
    if landed_cost_total > Decimal::ZERO && denom > Decimal::ZERO {
        let mut used = Decimal::ZERO;
        let last = pending.len() - 1;
        for (idx, p) in pending.iter().enumerate() {
            let share = if idx == last {
                landed_cost_total - used
            } else {
                let w = if allocate_by_qty { p.qty } else { p.goods_total };
                round_ccy(landed_cost_total * w / denom, ccy)
            };
            used += share;
            allocated_landed[idx] = share;
        }
    }

    let mut rec_lines: Vec<BooksGoodsReceiptLine> = Vec::with_capacity(pending.len());
    let mut all_je_ids: Vec<String> = Vec::new();
    let mut total_posted_cost = Decimal::ZERO;
    let mut total_qty_received = Decimal::ZERO;

    for (idx, p) in pending.iter().enumerate() {
        let landed_share = allocated_landed[idx];
        let target_cap = p.goods_total + landed_share;
        let effective_uc = if landed_share.is_zero() {
            p.goods_unit_cost
        } else {
            UnitCost::from_total_and_qty(target_cap, p.qty, ccy)?.amount()
        };

        let policy = LedgerPolicy::new(ccy)
            .with_writer(BOOKS_WRITER_ID)
            .with_part(PartValuationConfig::new(
                p.part_id.clone(),
                p.unit,
                ValuationMethod::Fifo,
                InventoryClass::Raw,
                ccy,
            ));

        let ref_str = if pending.len() == 1 {
            format!("{}:{}", po.po_id, receipt_id)
        } else {
            format!("{}:{}:L{}", po.po_id, receipt_id, idx + 1)
        };
        let mut movement = MovementRequest::goods_receipt_po(
            ws.company().clone(),
            PlantId::new(DEFAULT_PLANT),
            StorageLocation::new(DEFAULT_STORAGE_LOCATION),
            p.part_id.clone(),
            Qty::new(p.qty, p.unit),
            effective_uc,
            req.date,
            ref_str,
        );
        movement.lot_id = Some(p.lot_id.clone());
        movement.order_id = Some(po.po_id.clone());

        let posted = LedgerService::post_movement(ws.store(), &actor, &policy, movement)?;
        let je_id = posted
            .journal_entry
            .as_ref()
            .map(|j| j.id.clone())
            .unwrap_or_default();
        let line_posted_total = posted.total_value.amount;
        if !je_id.is_empty() {
            all_je_ids.push(je_id.clone());
        }
        total_posted_cost += line_posted_total;
        total_qty_received += p.qty;

        rec_lines.push(BooksGoodsReceiptLine {
            part_id: p.part_id.clone(),
            lot_id: p.lot_id.clone(),
            unit: p.unit,
            quantity: p.qty,
            goods_unit_cost: p.goods_unit_cost,
            allocated_landed_cost: landed_share,
            effective_unit_cost: effective_uc,
            total_cost: line_posted_total,
            stock_event_id: posted.stock_event_id.to_string(),
            journal_entry_id: je_id,
        });
    }

    // If any landed charge specified a custom clearing/payable account != 2110, reclassify out of 2110.
    if !custom_clearing_reclasses.is_empty() {
        let engine = build_finance_engine(ws)?;
        let mut je_lines = Vec::new();
        let mut reclass_total = Decimal::ZERO;
        for (acct, amt, desc) in custom_clearing_reclasses {
            reclass_total += amt;
            je_lines.push(JournalLine::credit(
                acct,
                amt,
                ccy,
                format!("Landed cost ({desc}) on receipt {receipt_id}"),
            ));
        }
        je_lines.insert(
            0,
            JournalLine::debit(
                accounts::GR_IR_CLEARING,
                reclass_total,
                ccy,
                format!("Reclassify landed cost clearing on receipt {receipt_id}"),
            ),
        );
        let reclass_je = JournalEntry {
            id: format!("LC-CLR-{receipt_id}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("{}:{receipt_id}:LC", po.po_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: actor.id.clone(),
        };
        let posted_lc = engine.post_journal(ws.store(), &actor, reclass_je)?;
        all_je_ids.push(posted_lc.entry.id);
    }

    let first = &rec_lines[0];
    let rec = BooksGoodsReceipt {
        receipt_id: receipt_id.to_string(),
        po_id: po.po_id.clone(),
        date: req.date,
        part_id: first.part_id.clone(),
        lot_id: first.lot_id.clone(),
        quantity: total_qty_received,
        unit_cost: first.effective_unit_cost,
        total_cost: total_posted_cost,
        stock_event_id: first.stock_event_id.clone(),
        journal_entry_id: first.journal_entry_id.clone(),
        goods_cost: total_goods_val,
        landed_cost_total,
        lines: rec_lines,
        all_journal_entry_ids: all_je_ids,
    };

    let mut meta_events = vec![
        EventEnvelope::new(
            ws.company().clone(),
            Some(PlantId::new(DEFAULT_PLANT)),
            &actor.id,
            BOOKS_WRITER_ID,
            "books_receipt",
            receipt_id,
            "books.po_received",
            serde_json::to_value(&rec)?,
        )
        .with_occurred_at(date_to_utc(req.date)),
    ];
    if landed_cost_total > Decimal::ZERO {
        meta_events.push(
            EventEnvelope::new(
                ws.company().clone(),
                Some(PlantId::new(DEFAULT_PLANT)),
                &actor.id,
                BOOKS_WRITER_ID,
                "po",
                &po.po_id,
                "po.landed_cost_allocated",
                serde_json::json!({
                    "po_id": po.po_id,
                    "receipt_id": receipt_id,
                    "landed_cost_total": landed_cost_total.to_string(),
                    "charges": req.landed_cost_charges,
                }),
            )
            .with_occurred_at(date_to_utc(req.date)),
        );
    }
    ws.store().append(&meta_events)?;
    if let Some(tenant_db) = ws.tenant_db() {
        let mut incremented_in_master = false;
        tenant_db.with_writer_tx(|tx| {
            if let Some(existing) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.po_id)? {
                let mut updated = existing.data;
                for p in &pending {
                    let mut rem = p.qty;
                    for ml in updated.lines.iter_mut().filter(|l| l.item_id == p.part_id) {
                        if rem <= Decimal::ZERO {
                            break;
                        }
                        let line_open = (ml.qty_ordered - ml.qty_received).max(Decimal::ZERO);
                        let add = rem.min(line_open);
                        if add > Decimal::ZERO {
                            ml.qty_received += add;
                            rem -= add;
                        }
                    }
                    if rem > Decimal::ZERO
                        && let Some(ml) = updated.lines.iter_mut().find(|l| l.item_id == p.part_id)
                    {
                        ml.qty_received += rem;
                    }
                }
                let all_received = !updated.lines.is_empty()
                    && updated.lines.iter().all(|l| l.qty_received >= l.qty_ordered);
                let any_received = updated.lines.iter().any(|l| l.qty_received > Decimal::ZERO);
                updated.status = if all_received {
                    PurchaseOrderStatus::Received
                } else if any_received {
                    PurchaseOrderStatus::PartiallyReceived
                } else {
                    updated.status
                };
                let _ = MasterStore::update(tx, &updated, existing.version)?;
                incremented_in_master = true;
            }
            Ok(())
        })?;
        if !incremented_in_master
            && let Ok(updated_pos) = list_purchase_orders(ws)
            && let Some(updated_po) = updated_pos.into_iter().find(|p| p.po_id == po.po_id)
        {
            sync_po_to_master(ws, &updated_po, None);
        }
    }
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

/// Resolves the default vendor-bill expense category semantically from the active tenant's CoA
/// and [`bomcad_master::BusinessProfile`] so `ag_farm` defaults to `6280` Farm Supplies (or `6329`
/// Other Farm Expenses) and never falls back to SMB code `6320` (Commodity Checkoff Fees on farms).
pub(crate) fn resolve_default_bill_expense_account(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> AccountCode {
    let is_active_expense = |code: &str| -> Option<AccountCode> {
        let ac = AccountCode::from(code);
        catalog
            .get(&ac)
            .filter(|a| a.active && a.account_type == AccountType::Expense)
            .map(|a| a.code.clone())
    };

    let is_ag_farm = ws.business_profile() == Some(bomcad_master::BusinessProfile::AgFarm)
        || catalog
            .get(&AccountCode::from("6320"))
            .is_some_and(|a| a.name.to_ascii_lowercase().contains("checkoff"));

    if is_ag_farm {
        for preferred in ["6280", "6329"] {
            if let Some(code) = is_active_expense(preferred) {
                return code;
            }
        }
        if let Some(a) = catalog.values().find(|a| {
            a.active
                && a.account_type == AccountType::Expense
                && a.role == AccountRole::Expense
                && a.code.as_str() != "6000"
                && a.code.as_str() != "6320"
        }) {
            return a.code.clone();
        }
        return AccountCode::from("6280");
    }

    if let Some(a) = catalog.values().find(|a| {
        a.active
            && a.account_type == AccountType::Expense
            && a.role == AccountRole::Expense
            && a.name.to_ascii_lowercase().contains("suppl")
    }) {
        return a.code.clone();
    }
    if let Some(code) = is_active_expense(crate::accounts::small_biz_accounts::OFFICE_SHOP_SUPPLIES)
    {
        return code;
    }
    if let Some(a) = catalog.values().find(|a| {
        a.active
            && a.account_type == AccountType::Expense
            && a.role == AccountRole::Expense
            && a.code.as_str() != "6000"
    }) {
        return a.code.clone();
    }
    resolve_account_in_catalog(
        catalog,
        AccountRole::Expense,
        crate::accounts::small_biz_accounts::OFFICE_SHOP_SUPPLIES,
    )
}

/// Posts a single-line or multi-line vendor bill into canonical `bomcad-finance` AP subledger +
/// GL (`2100`), clearing `2110` GR/IR (and sweeping any price/rounding variance to `5100` PPV so
/// `2110 == 0.00`) or debiting multiple expense/asset lines with optional `DimensionTags` under
/// ONE vendor invoice number. Idempotent by `(vendor_id, bill_id)`.
pub fn record_vendor_bill(
    ws: &BooksWorkspace,
    req: impl Into<RecordBillV2Request>,
) -> ErpResult<BooksBill> {
    submit_vendor_bill(ws, req.into(), None)
}

pub(crate) fn record_vendor_bill_submission(
    ws: &BooksWorkspace,
    submission: VendorBillSubmission,
) -> ErpResult<BooksBill> {
    submit_vendor_bill(ws, submission.bill, submission.original_invoice)
}

fn submit_vendor_bill(
    ws: &BooksWorkspace,
    req: RecordBillV2Request,
    upload: Option<OriginalInvoiceUpload>,
) -> ErpResult<BooksBill> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.bills.record")?;
    if upload.is_some() && req.attachment_id.is_some() {
        return Err(ErpError::Validation(
            "Choose one original invoice for this bill.".into(),
        ));
    }
    let original = upload.map(OriginalInvoice::decode).transpose()?;
    let prepare = || prepare_vendor_bill(ws, &req, &actor, original.as_ref());

    if let Some(db) = ws.store().as_tenant_db() {
        return db.commit_from_snapshot(prepare, |tx, (bill, events)| {
            if !events.is_empty() {
                TenantDb::append_expected_in_tx(tx, &[("ap", &bill.internal_bill_id, 0)], &events)?;
                if let Some(file) = &original {
                    file.store(ws)?;
                }
            }
            Ok(bill)
        });
    }

    let (bill, events) = prepare()?;
    if !events.is_empty() {
        if let Some(file) = &original {
            file.store(ws)?;
        }
        ws.store()
            .append_expected("ap", &bill.internal_bill_id, 0, &events)?;
    }
    Ok(bill)
}

fn prepare_vendor_bill(
    ws: &BooksWorkspace,
    req: &RecordBillV2Request,
    actor: &Actor,
    original: Option<&OriginalInvoice>,
) -> ErpResult<(BooksBill, Vec<EventEnvelope>)> {
    let bill_id = req.bill_id.trim();
    if bill_id.is_empty() {
        return Err(ErpError::Validation("bill_id must not be empty".into()));
    }
    let vendor_id = req.vendor_id.trim();
    if vendor_id.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }

    let ccy = ws.currency();
    let catalog = load_accounts_catalog(ws)?;
    let is_multiline = !req.lines.is_empty();

    let (amt, normalized_lines) = if is_multiline {
        let mut sum = Decimal::ZERO;
        let mut norm = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.iter().enumerate() {
            let acct = require_active_account(&catalog, &line.account_code)?;
            let l_amt = round_ccy(line.amount, ccy);
            if l_amt.is_zero() {
                return Err(ErpError::Validation(format!(
                    "bill '{}' line {} amount must be non-zero",
                    bill_id,
                    idx + 1
                )));
            }
            sum += l_amt;
            norm.push(BillLineInput {
                account_code: acct.code.as_str().to_string(),
                amount: l_amt,
                memo: line.memo.trim().to_string(),
                dimensions: line.dimensions.clone(),
            });
        }
        if sum <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "multi-line vendor bill net total must be positive".into(),
            ));
        }
        if let Some(explicit) = req.amount {
            let exp_r = round_ccy(explicit, ccy);
            if !exp_r.is_zero() && exp_r != sum {
                return Err(ErpError::Validation(format!(
                    "bill '{}' explicit amount ({exp_r}) != sum of lines ({sum})",
                    bill_id
                )));
            }
        }
        (sum, norm)
    } else {
        let raw_amt = req.amount.unwrap_or(Decimal::ZERO);
        let a = round_ccy(raw_amt, ccy);
        if a <= Decimal::ZERO {
            return Err(ErpError::Validation("bill amount must be positive".into()));
        }
        (a, Vec::new())
    };

    let internal_id = scoped_internal_bill_id(vendor_id, bill_id);
    let printed_ref = if req.printed_reference.trim().is_empty() {
        bill_id.to_string()
    } else {
        req.printed_reference.trim().to_string()
    };
    let due_date = req
        .due_date
        .unwrap_or_else(|| req.date + chrono::Duration::days(30));
    let attachment_id = original
        .map(|file| file.attachment_id.clone())
        .or_else(|| req.attachment_id.clone());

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
        if original.is_some()
            && (existing.attachment_id != attachment_id
                || existing.printed_reference != printed_ref
                || existing.due_date != due_date
                || existing.lines != normalized_lines
                || existing.receipt_id != req.receipt_id)
        {
            return Err(ErpError::Validation(
                "This bill was already recorded with different details or a different file. Open the saved bill to check it.".into(),
            ));
        }
        return Ok((existing.clone(), Vec::new()));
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

    // Validate receipt match if provided.
    let mut resolved_part = PartId::new("");
    let mut resolved_vendor_name = req.vendor_name.trim().to_string();
    let mut matched_receipt: Option<BooksGoodsReceipt> = None;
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
        matched_receipt = Some(rec);
    }

    let offset_code = if is_multiline {
        AccountCode::from(normalized_lines[0].account_code.as_str())
    } else {
        match req
            .offset_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => require_active_account(&catalog, c)?.code,
            None if req.receipt_id.is_some() => AccountCode::from(accounts::GR_IR_CLEARING),
            None => resolve_default_bill_expense_account(ws, &catalog),
        }
    };

    let desc = if req.description.trim().is_empty() {
        format!("Supplier bill {} ({})", printed_ref, resolved_vendor_name)
    } else {
        req.description.trim().to_string()
    };

    let tax_lines: Vec<TaxInvoiceLine> = if is_multiline {
        normalized_lines
            .iter()
            .enumerate()
            .map(|(idx, l)| TaxInvoiceLine {
                line_no: (idx + 1) as u32,
                part_id: PartId::new(""),
                description: if l.memo.is_empty() {
                    format!("Account {}", l.account_code)
                } else {
                    l.memo.clone()
                },
                quantity: Decimal::ONE,
                unit: Unit::Ea,
                unit_price: l.amount,
                line_total: l.amount,
                commodity_code: None,
                tax_category: "EXEMPT".to_string(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            })
            .collect()
    } else {
        vec![TaxInvoiceLine {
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
        }]
    };

    let tax_invoice = TaxInvoice {
        invoice_id: internal_id.clone(),
        company: ws.company().clone(),
        series: "BILL".to_string(),
        folio: printed_ref.clone(),
        kind: InvoiceKind::Standard,
        issue_datetime: date_to_utc(req.date),
        due_date,
        currency: ccy,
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
        lines: tax_lines,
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
    let (posted, mut events) = if is_multiline {
        let dist: Vec<SubledgerDistributionLine> = normalized_lines
            .iter()
            .map(|l| SubledgerDistributionLine {
                account: AccountCode::from(l.account_code.as_str()),
                is_debit: l.amount > Decimal::ZERO,
                amount: l.amount.abs(),
                memo: if l.memo.is_empty() {
                    desc.clone()
                } else {
                    l.memo.clone()
                },
                dimensions: l.dimensions.clone(),
                part_id: None,
                lot_id: None,
            })
            .collect();
        engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, ccy, dist)?
    } else if let Some(ref rec) = matched_receipt
        && offset_code.as_str() == accounts::GR_IR_CLEARING
    {
        // Track previously matched bills against this receipt so split goods + freight/tariff bills
        // clear 2110 cleanly AND any price/rounding variance sweeps to 5100 PPV leaving 2110 == 0.00!
        let prev_matched: Decimal = existing_bills
            .iter()
            .filter(|b| b.receipt_id.as_deref() == Some(rec.receipt_id.as_str()))
            .map(|b| b.amount)
            .sum();
        let remaining_gr_ir = (rec.total_cost - prev_matched).max(Decimal::ZERO);
        let mut dist = Vec::new();
        if amt > remaining_gr_ir {
            if remaining_gr_ir > Decimal::ZERO {
                dist.push(SubledgerDistributionLine {
                    account: AccountCode::from(accounts::GR_IR_CLEARING),
                    is_debit: true,
                    amount: remaining_gr_ir,
                    memo: format!("Clear GR/IR for receipt {}", rec.receipt_id),
                    dimensions: req.dimensions.clone(),
                    part_id: None,
                    lot_id: None,
                });
            }
            let ppv = amt - remaining_gr_ir;
            dist.push(SubledgerDistributionLine {
                account: AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE),
                is_debit: true,
                amount: ppv,
                memo: format!(
                    "Purchase price / rounding variance on receipt {}",
                    rec.receipt_id
                ),
                dimensions: req.dimensions.clone(),
                part_id: None,
                lot_id: None,
            });
            engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, ccy, dist)?
        } else if amt < remaining_gr_ir
            && (req.final_receipt_match || (remaining_gr_ir - amt) <= Decimal::new(5, 2))
        {
            let fav_ppv = remaining_gr_ir - amt;
            dist.push(SubledgerDistributionLine {
                account: AccountCode::from(accounts::GR_IR_CLEARING),
                is_debit: true,
                amount: remaining_gr_ir,
                memo: format!("Clear GR/IR for receipt {}", rec.receipt_id),
                dimensions: req.dimensions.clone(),
                part_id: None,
                lot_id: None,
            });
            dist.push(SubledgerDistributionLine {
                account: AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE),
                is_debit: false,
                amount: fav_ppv,
                memo: format!(
                    "Favorable purchase price / rounding variance on receipt {}",
                    rec.receipt_id
                ),
                dimensions: req.dimensions.clone(),
                part_id: None,
                lot_id: None,
            });
            engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, ccy, dist)?
        } else if req.dimensions.is_some() {
            dist.push(SubledgerDistributionLine {
                account: offset_code.clone(),
                is_debit: true,
                amount: amt,
                memo: desc.clone(),
                dimensions: req.dimensions.clone(),
                part_id: None,
                lot_id: None,
            });
            engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, ccy, dist)?
        } else {
            engine.prepare_ap_invoice(
                ws.store(),
                actor,
                &tax_invoice,
                ccy,
                Some(offset_code.clone()),
            )?
        }
    } else if req.dimensions.is_some() {
        engine.prepare_ap_invoice_with_lines(
            ws.store(),
            actor,
            &tax_invoice,
            ccy,
            vec![SubledgerDistributionLine {
                account: offset_code.clone(),
                is_debit: true,
                amount: amt,
                memo: desc.clone(),
                dimensions: req.dimensions.clone(),
                part_id: None,
                lot_id: None,
            }],
        )?
    } else {
        engine.prepare_ap_invoice(
            ws.store(),
            actor,
            &tax_invoice,
            ccy,
            Some(offset_code.clone()),
        )?
    };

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
        attachment_id: attachment_id.clone(),
        lines: normalized_lines.clone(),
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
    events.push(meta_ev);

    let bill = BooksBill {
        internal_bill_id: internal_id,
        bill_id: bill_id.to_string(),
        vendor_id: vendor_id.to_string(),
        vendor_name: resolved_vendor_name,
        printed_reference: printed_ref,
        date: req.date,
        due_date,
        receipt_id: req.receipt_id.clone(),
        offset_account: offset_code,
        description: desc,
        amount: amt,
        open_amount: amt,
        status: "open".to_string(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        attachment_id,
        lines: normalized_lines,
    };
    Ok((bill, events))
}

/// Pays all or part of an open vendor bill from any Bank or Business Credit Card account.
/// Idempotent by `payment_id`. Accepts either [`PayBillRequest`] or [`PayBillV2Request`].
pub fn pay_vendor_bill(
    ws: &BooksWorkspace,
    req: impl Into<PayBillV2Request>,
) -> ErpResult<SubledgerSettlementPosting> {
    pay_vendor_bill_v2(ws, req.into())
}

/// Concrete-typed v2 bill payment entry point supporting optional linked Check Register recording.
pub fn pay_vendor_bill_v2(
    ws: &BooksWorkspace,
    req: PayBillV2Request,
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
    let pay_acct_code = pay_acct.code.clone();
    let ap_req = ApPaymentRequest {
        payment_id: pay_id.to_string(),
        company: ws.company().clone(),
        invoice_id: internal_id.clone(),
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
    let posted = engine.post_ap_payment(ws.store(), &actor, &ap_req)?;

    let should_issue_check = req.issue_check
        || req
            .payment_method
            .as_deref()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("check"));
    if should_issue_check {
        let bill_meta = list_vendor_bills(ws, NaiveDate::MAX)?
            .bills
            .into_iter()
            .find(|b| b.internal_bill_id == internal_id);
        let payee_vendor_id = bill_meta
            .as_ref()
            .map(|b| b.vendor_id.clone())
            .or_else(|| req.vendor_id.clone());
        let payee_name = bill_meta
            .as_ref()
            .map(|b| b.vendor_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| payee_vendor_id.clone().unwrap_or_else(|| "Vendor".to_string()));
        let bill_label = bill_meta
            .as_ref()
            .map(|b| b.printed_reference.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| req.bill_id.clone());
        crate::checks::record_linked_bill_payment_check(
            ws,
            &actor.id,
            pay_acct_code,
            req.date,
            req.check_number.as_deref(),
            payee_vendor_id,
            payee_name,
            bill_label,
            internal_id,
            posted.settled_amount,
            posted.journal.entry.id.clone(),
        )?;
    }
    Ok(posted)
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
        lines: Vec::new(),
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
            lines: m.lines,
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
            lines: Vec::new(),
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

pub(crate) fn resolve_bill_internal_id(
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;
    use bomcad_platform_db::TenantDb;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("austin")
    }

    fn scanned_bill_payload(bill_id: &str, bytes: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "bill_id": bill_id,
            "vendor_id": "MILL-CREEK",
            "vendor_name": "Mill Creek Print & Mail",
            "printed_reference": "MCP-2131",
            "date": "2026-12-10",
            "due_date": "2026-12-31",
            "lines": [{ "account_code": "6340", "amount": "114.49" }],
            "original_invoice": {
                "filename": "mill-creek.pdf",
                "content_base64": STANDARD.encode(bytes)
            },
            "sign_off": owner()
        })
    }

    #[test]
    fn scanned_bill_rolls_back_on_file_error_and_retries_with_the_same_original() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            CompanyCode::new("US01"),
            dir.path().join("attachments"),
            Some(BusinessProfile::LocalService),
        )
        .unwrap();
        let record = |payload| crate::dispatch::dispatch_json_with_workspace(&ws, "books.bills.record", payload);
        let original = b"%PDF-1.7\nFictional supplier invoice\n%%EOF";
        let blocked = ws
            .attachments_dir()
            .join(format!("{}.bin", sha256_hex(original)));
        std::fs::create_dir(&blocked).unwrap();
        let payload = scanned_bill_payload("BILL-2131", original);
        assert!(record(payload.clone()).is_err());
        assert!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.is_empty());
        assert!(ws.store().query(&EventFilter {
            event_type: Some("journal.posted".into()),
            ..Default::default()
        }).unwrap().is_empty());
        std::fs::remove_dir(blocked).unwrap();

        let invalid = scanned_bill_payload("BILL-2131", b"<svg>not a scan</svg>");
        assert!(record(invalid).is_err());
        assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 0);

        let saved = record(payload.clone()).unwrap();
        let attachment_id = saved["attachment_id"].as_str().unwrap();
        assert_eq!(saved["printed_reference"], "MCP-2131");
        assert_eq!(saved["due_date"], "2026-12-31");
        assert_eq!(saved["open_amount"], "114.49");
        let (meta, saved_bytes) = ws.read_attachment(attachment_id).unwrap();
        assert_eq!(meta.filename, "mill-creek.pdf");
        assert_eq!(meta.mime_type, "application/pdf");
        assert_eq!(saved_bytes, original);
        assert_eq!(record(payload).unwrap()["attachment_id"], attachment_id);
        let conflicting = scanned_bill_payload("BILL-2131", b"%PDF-1.7\nDifferent original\n%%EOF");
        assert!(record(conflicting).is_err());
        assert!(record(scanned_bill_payload("BILL-duplicate", original)).is_err());
        assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 2);
        assert_eq!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.len(), 1);
        let events = ws.store().query(&EventFilter {
            aggregate_id: Some(saved["journal_entry_id"].as_str().unwrap().into()),
            event_type: Some("journal.posted".into()),
            ..Default::default()
        }).unwrap();
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn concurrent_scans_cannot_record_the_same_vendor_invoice_twice() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            CompanyCode::new("US01"),
            dir.path().join("attachments"),
            Some(BusinessProfile::LocalService),
        )
        .unwrap();
        let start = std::sync::Barrier::new(2);
        let replies = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                start.wait();
                crate::dispatch::dispatch_json_with_workspace(
                    &ws,
                    "books.bills.record",
                    scanned_bill_payload("BILL-1", b"%PDF-1.7\nFirst scan\n%%EOF"),
                )
            });
            let second = scope.spawn(|| {
                start.wait();
                crate::dispatch::dispatch_json_with_workspace(
                    &ws,
                    "books.bills.record",
                    scanned_bill_payload("BILL-2", b"%PDF-1.7\nSecond scan\n%%EOF"),
                )
            });
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(replies.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(list_vendor_bills(&ws, d(2026, 12, 16)).unwrap().bills.len(), 1);
        assert_eq!(std::fs::read_dir(ws.attachments_dir()).unwrap().count(), 2);
    }

    #[test]
    fn books_po_blocks_draft_receipt_and_enforces_mmsta_01_04() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("MFG1"),
            dir.path().join("attachments"),
            Some(BusinessProfile::HardwareD2c),
        )
        .unwrap();

        // Seed a Draft PO in MasterStore plus two MMSTA-blocked items (`01` item-level, `04` plant-level).
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let draft_po: PurchaseOrderRecord = serde_json::from_value(serde_json::json!({
                "id": "PO-DRAFT-900",
                "company": "MFG1",
                "plant_id": "P01",
                "vendor_id": "V-ACME",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "draft",
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-OK",
                    "description": "Approved widget",
                    "unit_cost": "10.00",
                    "unit": "ea",
                    "qty_ordered": "5",
                    "qty_received": "0"
                }]
            }))
            .unwrap();
            MasterStore::create(tx, &draft_po)?;

            let blocked_01: ItemRecord = serde_json::from_value(serde_json::json!({
                "id": "PART-BLK-01",
                "company": "MFG1",
                "sku": "PART-BLK-01",
                "name": "Procurement Blocked Part",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "12.00",
                "default_sell_price": "25.00",
                "material_status": "01"
            }))
            .unwrap();
            MasterStore::create(tx, &blocked_01)?;

            let blocked_04: ItemRecord = serde_json::from_value(serde_json::json!({
                "id": "PART-BLK-04",
                "company": "MFG1",
                "sku": "PART-BLK-04",
                "name": "Fully Blocked Plant Part",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "15.00",
                "default_sell_price": "30.00",
                "plant_mrp": {
                    "P01": {
                        "material_status": "04"
                    }
                }
            }))
            .unwrap();
            MasterStore::create(tx, &blocked_04)?;

            let blocked_obsolete: ItemRecord = serde_json::from_value(serde_json::json!({
                "id": "PART-BLK-OBS",
                "company": "MFG1",
                "sku": "PART-BLK-OBS",
                "name": "Obsolete Part",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "18.00",
                "default_sell_price": "35.00",
                "material_status": "Obsolete"
            }))
            .unwrap();
            MasterStore::create(tx, &blocked_obsolete)?;

            let blocked_word: ItemRecord = serde_json::from_value(serde_json::json!({
                "id": "PART-BLK-WORD",
                "company": "MFG1",
                "sku": "PART-BLK-WORD",
                "name": "Plant Blocked Word Part",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "20.00",
                "default_sell_price": "40.00",
                "plant_mrp": {
                    "P01": {
                        "material_status": "BLOCKED"
                    }
                }
            }))
            .unwrap();
            MasterStore::create(tx, &blocked_word)?;
            Ok(())
        })
        .unwrap();

        // 1. Draft PO MUST remain `"draft"` in `books.po.list` (never `"open"`)!
        let pos = list_purchase_orders(&ws).unwrap();
        let draft = pos.iter().find(|p| p.po_id == "PO-DRAFT-900").unwrap();
        assert_eq!(draft.status, "draft");

        // 2. Receiving Draft PO via Books MUST fail closed!
        let rec_err = receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-DRAFT-1".into(),
                po_id: "PO-DRAFT-900".into(),
                date: d(2026, 6, 5),
                quantity: dec("5"),
                lot_id: "LOT-1".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            rec_err
                .to_string()
                .contains("Cannot receive unapproved Draft PO"),
            "unexpected error: {rec_err}"
        );

        // 3. Creating Books PO for MMSTA `01`, `04`, `obsolete`, or `blocked` part MUST return `MATERIAL_STATUS_BLOCKED`!
        for (po_id, part_id) in [
            ("PO-BLK-1", "PART-BLK-01"),
            ("PO-BLK-2", "PART-BLK-04"),
            ("PO-BLK-3", "PART-BLK-OBS"),
            ("PO-BLK-4", "PART-BLK-WORD"),
        ] {
            let err = create_purchase_order(
                &ws,
                CreatePoRequest {
                    po_id: po_id.into(),
                    date: d(2026, 6, 6),
                    vendor_id: "V-ACME".into(),
                    vendor_name: "Acme Metals".into(),
                    part_id: part_id.into(),
                    description: "Blocked purchase".into(),
                    quantity: dec("10"),
                    unit_price: dec("12.00"),
                    sign_off: owner(),
                },
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("MATERIAL_STATUS_BLOCKED"),
                "expected MATERIAL_STATUS_BLOCKED for {part_id}, got: {err}"
            );
        }
    }

    #[test]
    fn landed_cost_receipts_follow_company_and_plant_without_changing_the_books_register() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            CompanyCode::new("MFG1"),
            dir.path().join("attachments"),
            Some(BusinessProfile::HardwareD2c),
        )
        .unwrap();
        for (company, plant, id) in [
            ("MFG1", "P1", "GR1"),
            ("MFG1", "P2", "GR2"),
            ("MFG2", "P1", "GR3"),
        ] {
            ws.store()
                .append(&[EventEnvelope::new(
                    CompanyCode::new(company),
                    Some(PlantId::new(plant)),
                    "buyer",
                    "procure",
                    "po",
                    "PO1",
                    "po.received",
                    serde_json::json!({"receipt": {
                        "gr_id": id, "po_id": "PO1", "plant": plant, "receipt_date": "2026-06-01",
                        "lines": [{
                            "part_id": "BOARD", "quantity_received": "100", "unit": "ea",
                            "extended_value": {"amount": "1480.00", "currency": "USD"},
                            "storage_location": "Bin A"
                        }]
                    }}),
                )])
                .unwrap();
        }
        let mut buyer = bomcad_erp_core::Actor::system_admin("buyer");
        buyer.allowed_plants = vec![PlantId::new("P1")];
        let receipts = list_landed_cost_receipts(&ws, &buyer).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].gr_id, "GR1");
        assert_eq!(receipts[0].lines[0].extended_value.amount, dec("1480"));
        assert!(list_goods_receipts(&ws).unwrap().is_empty());
    }

    #[test]
    fn mixed_ops_and_books_partial_po_receipts_accumulate_and_block_over_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("MFG1"),
            dir.path().join("attachments"),
            Some(BusinessProfile::HardwareD2c),
        )
        .unwrap();

        // Scenario 1: Ops-first (4) -> Books-second (3) -> Books-third (3) on a 10-unit Ops PO.
        db.with_writer_tx(|tx| {
            let ops_po: PurchaseOrderRecord = serde_json::from_value(serde_json::json!({
                "id": "PO-OPS-FIRST-10",
                "company": "MFG1",
                "plant_id": "P01",
                "vendor_id": "V-ACME",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "partially_received",
                "lines": [{
                    "line_no": 1,
                    "item_id": "BRKT-AL-100",
                    "description": "CNC Bracket",
                    "unit_cost": "10.00",
                    "unit": "ea",
                    "qty_ordered": "10",
                    "qty_received": "4"
                }]
            }))
            .unwrap();
            MasterStore::create(tx, &ops_po)?;
            Ok(())
        })
        .unwrap();

        let p0 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-OPS-FIRST-10")
            .unwrap();
        assert_eq!(p0.received_qty, dec("4"));
        assert_eq!(p0.status, "partially_received");

        // Over-receiving past 10 (4 already received + 7 requested = 11 > 10) MUST fail closed!
        let over_err = receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-OPS-OVER".into(),
                po_id: "PO-OPS-FIRST-10".into(),
                date: d(2026, 6, 2),
                quantity: dec("7"),
                lot_id: "LOT-OVER".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(over_err, ErpError::Validation(_)),
            "expected validation error on over-receipt, got: {over_err}"
        );

        // Books-second receives 3 -> cumulative qty_received MUST be 7 (not max(3, 4) = 4)!
        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-OPS-B1".into(),
                po_id: "PO-OPS-FIRST-10".into(),
                date: d(2026, 6, 3),
                quantity: dec("3"),
                lot_id: "LOT-B1".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let p1 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-OPS-FIRST-10")
            .unwrap();
        assert_eq!(p1.received_qty, dec("7"));
        assert_eq!(p1.lines[0].received_qty, dec("7"));
        assert_eq!(p1.status, "partially_received");

        // Books-third receives final 3 -> cumulative qty_received MUST be 10, status `"received"`!
        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-OPS-B2".into(),
                po_id: "PO-OPS-FIRST-10".into(),
                date: d(2026, 6, 4),
                quantity: dec("3"),
                lot_id: "LOT-B2".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let p2 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-OPS-FIRST-10")
            .unwrap();
        assert_eq!(p2.received_qty, dec("10"));
        assert_eq!(p2.lines[0].received_qty, dec("10"));
        assert_eq!(p2.status, "received");
        let master_p2 = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-OPS-FIRST-10"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(master_p2.lines[0].qty_received, dec("10"));
        assert_eq!(master_p2.status, PurchaseOrderStatus::Received);

        // Scenario 2: Books (4) -> Ops (3 simulated on MasterStore) -> Books (3) yields 10, `"received"`.
        create_purchase_order(
            &ws,
            CreatePoRequest {
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 5),
                vendor_id: "V-ACME".into(),
                vendor_name: "Acme Metals".into(),
                part_id: "SHAFT-304".into(),
                description: "Stainless Shaft".into(),
                quantity: dec("10"),
                unit_price: dec("25.00"),
                sign_off: owner(),
            },
        )
        .unwrap();

        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-ALT-B1".into(),
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 6),
                quantity: dec("4"),
                lot_id: "LOT-ALT-1".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let alt1 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-ALT-10")
            .unwrap();
        assert_eq!(alt1.received_qty, dec("4"));
        assert_eq!(alt1.status, "partially_received");

        // Simulate Ops receiving 3 directly on MasterStore (`4 + 3 = 7`).
        db.with_writer_tx(|tx| {
            let mut stored = MasterStore::get::<PurchaseOrderRecord>(tx, "PO-ALT-10")?
                .expect("PO-ALT-10 mirrored in MasterStore");
            stored.data.lines[0].qty_received += dec("3");
            stored.data.status = PurchaseOrderStatus::PartiallyReceived;
            let _ = MasterStore::update(tx, &stored.data, stored.version)?;
            Ok(())
        })
        .unwrap();
        let alt2 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-ALT-10")
            .unwrap();
        assert_eq!(alt2.received_qty, dec("7"));
        assert_eq!(alt2.status, "partially_received");

        // Attempting to over-receive 4 via Books (`7 + 4 = 11 > 10`) MUST fail closed!
        let alt_over = receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-ALT-OVER".into(),
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 7),
                quantity: dec("4"),
                lot_id: "LOT-ALT-OVER".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(alt_over, ErpError::Validation(_)),
            "expected validation error on over-receipt, got: {alt_over}"
        );

        // Books receives final 3 (`7 + 3 = 10`) -> status MUST become `"received"`!
        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-ALT-B2".into(),
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 8),
                quantity: dec("3"),
                lot_id: "LOT-ALT-2".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        // Idempotent retry of the same receipt_id must NOT double-increment MasterStore.
        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-ALT-B2".into(),
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 8),
                quantity: dec("3"),
                lot_id: "LOT-ALT-2".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let alt3 = list_purchase_orders(&ws)
            .unwrap()
            .into_iter()
            .find(|p| p.po_id == "PO-ALT-10")
            .unwrap();
        assert_eq!(alt3.received_qty, dec("10"));
        assert_eq!(alt3.lines[0].received_qty, dec("10"));
        assert_eq!(alt3.status, "received");

        // Subsequent receive attempt against fully received PO fails closed.
        let closed_err = receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-ALT-EXTRA".into(),
                po_id: "PO-ALT-10".into(),
                date: d(2026, 6, 9),
                quantity: dec("1"),
                lot_id: "LOT-ALT-EXTRA".into(),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(closed_err, ErpError::Validation(_)),
            "expected validation error after full receipt, got: {closed_err}"
        );
    }

    #[test]
    fn ag_farm_default_bill_expense_resolves_to_farm_supplies_never_6320_checkoff() {
        let dir = tempfile::tempdir().unwrap();
        let db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(dir.path().join("workspace.sqlite")).unwrap(),
        );
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            bomcad_erp_core::CompanyCode::new("FARM01"),
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::AgFarm),
        )
        .unwrap();

        let bill = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "BILL-SUPPLIES-01".into(),
                date: d(2026, 4, 10),
                due_date: Some(d(2026, 5, 10)),
                vendor_id: "V-TRACTOR-SUPPLY".into(),
                vendor_name: "Tractor Supply Co.".into(),
                printed_reference: "TSC-9901".into(),
                receipt_id: None,
                offset_account: None,
                description: "Baling twine & fencing staples".into(),
                amount: dec("415.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(bill.offset_account.as_str(), "6280");
        assert_ne!(bill.offset_account.as_str(), "6320");
    }

    #[test]
    fn default_plant_selection_sorts_by_plant_id_ascending() {
        let dir = tempfile::tempdir().unwrap();
        let db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(dir.path().join("workspace.sqlite")).unwrap(),
        );
        let company = bomcad_erp_core::CompanyCode::new("PLTSORT");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(
                tx,
                company.as_str(),
                bomcad_master::BusinessProfile::CncJobShop,
            )?;
            // Insert PLT-A first, then PLT-Z second so PLT-Z has the newer updated_at timestamp.
            for (pid, name) in [("PLT-A", "Alpha Plant"), ("PLT-Z", "Zulu Plant")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: company.clone(),
                        name: name.to_string(),
                        address: bomcad_master::PostalAddress::default(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            std::sync::Arc::clone(&db),
            company,
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::CncJobShop),
        )
        .unwrap();

        create_purchase_order(
            &ws,
            CreatePoRequest {
                po_id: "PO-PLANT-SORT-1".into(),
                date: d(2026, 6, 1),
                vendor_id: "V-ACME".into(),
                vendor_name: "Acme Metals".into(),
                part_id: "BAR-6061".into(),
                description: "Aluminum Bar".into(),
                quantity: dec("5"),
                unit_price: dec("40.00"),
                sign_off: owner(),
            },
        )
        .unwrap();

        let synced = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-PLANT-SORT-1"))
            .unwrap()
            .expect("PO synced to MasterStore");
        assert_eq!(synced.data.plant_id, PlantId::new("PLT-A"));
    }
}

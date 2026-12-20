use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Actor, Currency, DimensionTags, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, InMemoryEventStore, InvoiceKind, PartId, PartyTaxInfo, TaxInvoice,
    TaxInvoiceLine, Unit, accounts,
};
use bomcad_finance::{
    AgingBucket, ApPaymentRequest, SubledgerDistributionLine, SubledgerKind,
    SubledgerSettlementPosting,
};
use bomcad_master::{MasterStore, VendorRecord};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{ReceivedGoods, received_goods};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, load_accounts_catalog, require_active_account,
    resolve_account_in_catalog,
};
use crate::types::{ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, round_ccy};
use crate::workspace::{BooksWorkspace, attachment_id_from_sha256, sha256_hex};

fn default_vendor_id() -> String {
    "V-SUPPLIER".to_string()
}

fn default_vendor_name() -> String {
    "Primary Supplier".to_string()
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub fx_rate_to_functional: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub functional_amount: Option<Decimal>,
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

/// Vendor bill request supporting either a single `offset_account` or
/// multi-line `lines: Vec<BillLineInput>` (with optional per-line `dimensions`) under one vendor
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub fx_rate_to_functional: Option<Decimal>,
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
            currency: None,
            fx_rate_to_functional: None,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub fx_rate_to_functional: Option<Decimal>,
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
            currency: None,
            fx_rate_to_functional: None,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    fx_rate_to_functional: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    functional_amount: Option<Decimal>,
    journal_entry_id: String,
    attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lines: Vec<BillLineInput>,
}

/// Goods received on the company's purchase orders that this person may see. A supplier bill
/// matches one of them, and freight and duty are added to them.
pub(crate) fn list_goods_received(
    ws: &BooksWorkspace,
    actor: &Actor,
) -> ErpResult<Vec<ReceivedGoods>> {
    let mut receipts = received_goods(ws.store(), ws.company())?;
    receipts.retain(|r| actor.can_access_scope(ws.company(), Some(&r.receipt.plant)));
    Ok(receipts)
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

    ws.store().commit_from_snapshot(prepare, |tx, (bill, events)| {
        if !events.is_empty() {
            TenantDb::append_expected_in_tx(tx, &[("ap", &bill.internal_bill_id, 0)], &events)?;
            if let Some(file) = &original {
                file.store(ws)?;
            }
        }
        Ok(bill)
    })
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

    let fn_ccy = ws.currency();
    let ccy = req.currency.unwrap_or(fn_ccy);
    let fx_rate = match req.fx_rate_to_functional {
        Some(r) => {
            if r <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "fx_rate_to_functional must be positive".into(),
                ));
            }
            if ccy == fn_ccy && r != Decimal::ONE {
                return Err(ErpError::Validation(format!(
                    "fx_rate_to_functional must be 1 for functional currency {fn_ccy}"
                )));
            }
            r
        }
        None => {
            if ccy != fn_ccy {
                return Err(ErpError::Validation(format!(
                    "fx_rate_to_functional is required when recording a bill in {ccy} (functional currency is {fn_ccy})"
                )));
            }
            Decimal::ONE
        }
    };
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

    // A bill names the goods it pays for by their receipt.
    let mut resolved_part = PartId::new("");
    let mut resolved_vendor_name = req.vendor_name.trim().to_string();
    let mut matched_receipt: Option<ReceivedGoods> = None;
    if let Some(ref rec_id) = req.receipt_id {
        let rec = list_goods_received(ws, actor)?
            .into_iter()
            .find(|r| r.receipt.gr_id == rec_id.trim())
            .ok_or_else(|| ErpError::NotFound(format!("goods receipt '{rec_id}' not found")))?;
        if let Some(line) = rec.receipt.lines.first() {
            resolved_part = line.part_id.clone();
        }
        if resolved_vendor_name.is_empty() || resolved_vendor_name == default_vendor_name() {
            resolved_vendor_name = saved_vendor_name(ws, rec.receipt.vendor_id.as_str());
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
        fx_rate_to_functional: fx_rate,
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
        let mut dist: Vec<SubledgerDistributionLine> = normalized_lines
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
        if let Some(ref rec) = matched_receipt {
            settle_receipt(
                &mut dist,
                &rec.receipt.gr_id,
                remaining_clearing(rec, &existing_bills),
                req.final_receipt_match,
                &req.dimensions,
            );
        }
        engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, fn_ccy, dist)?
    } else if let Some(ref rec) = matched_receipt
        && offset_code.as_str() == accounts::GR_IR_CLEARING
    {
        let mut dist = vec![SubledgerDistributionLine {
            account: offset_code.clone(),
            is_debit: true,
            amount: amt,
            memo: desc.clone(),
            dimensions: req.dimensions.clone(),
            part_id: None,
            lot_id: None,
        }];
        settle_receipt(
            &mut dist,
            &rec.receipt.gr_id,
            remaining_clearing(rec, &existing_bills),
            req.final_receipt_match,
            &req.dimensions,
        );
        engine.prepare_ap_invoice_with_lines(ws.store(), actor, &tax_invoice, fn_ccy, dist)?
    } else if req.dimensions.is_some() {
        engine.prepare_ap_invoice_with_lines(
            ws.store(),
            actor,
            &tax_invoice,
            fn_ccy,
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
            fn_ccy,
            Some(offset_code.clone()),
        )?
    };

    let fn_amt = round_ccy(amt * fx_rate, fn_ccy);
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
        currency: Some(ccy),
        fx_rate_to_functional: Some(fx_rate),
        functional_amount: Some(fn_amt),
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
        currency: Some(ccy),
        fx_rate_to_functional: Some(fx_rate),
        functional_amount: Some(fn_amt),
        status: "open".to_string(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        attachment_id,
        lines: normalized_lines,
    };
    Ok((bill, events))
}

fn saved_vendor_name(ws: &BooksWorkspace, vendor_id: &str) -> String {
    ws.store()
        .with_reader(|conn| MasterStore::get::<VendorRecord>(conn, vendor_id))
        .ok()
        .flatten()
        .map(|vendor| vendor.data.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| vendor_id.to_string())
}

/// What a receipt still owes GR/IR clearing after the bills already matched to it.
fn remaining_clearing(receipt: &ReceivedGoods, bills: &[BooksBill]) -> Decimal {
    let billed: Decimal = bills
        .iter()
        .filter(|bill| bill.receipt_id.as_deref() == Some(receipt.receipt.gr_id.as_str()))
        .map(|bill| {
            if bill.lines.is_empty() {
                bill.amount
            } else {
                bill.lines
                    .iter()
                    .filter(|line| line.account_code == accounts::GR_IR_CLEARING)
                    .map(|line| line.amount)
                    .sum()
            }
        })
        .sum();
    (receipt.clearing - billed).max(Decimal::ZERO)
}

/// Clears what the receipt owes GR/IR with the bill's GR/IR lines. A bill above the receipt moves
/// the difference to purchase price variance; a bill below it does so on the receipt's final bill
/// or when the difference is rounding.
fn settle_receipt(
    dist: &mut Vec<SubledgerDistributionLine>,
    receipt: &str,
    remaining: Decimal,
    final_bill: bool,
    dimensions: &Option<DimensionTags>,
) {
    let clears = |line: &SubledgerDistributionLine| {
        line.is_debit && line.account.as_str() == accounts::GR_IR_CLEARING
    };
    let cleared: Decimal = dist.iter().filter(|line| clears(line)).map(|line| line.amount).sum();
    let variance = cleared - remaining;
    if cleared.is_zero()
        || variance.is_zero()
        || (variance < Decimal::ZERO && !final_bill && -variance > Decimal::new(5, 2))
    {
        return;
    }
    if variance > Decimal::ZERO {
        let mut excess = variance;
        for line in dist.iter_mut().rev().filter(|line| clears(line)) {
            let taken = excess.min(line.amount);
            line.amount -= taken;
            excess -= taken;
        }
        dist.retain(|line| !line.amount.is_zero());
    } else if let Some(line) = dist.iter_mut().rev().find(|line| clears(line)) {
        line.amount -= variance;
    }
    dist.push(SubledgerDistributionLine {
        account: AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE),
        is_debit: variance > Decimal::ZERO,
        amount: variance.abs(),
        memo: format!("Purchase price variance on receipt {receipt}"),
        dimensions: dimensions.clone(),
        part_id: None,
        lot_id: None,
    });
}

/// Pays all or part of an open vendor bill from any Bank or Business Credit Card account,
/// optionally recording a linked Check Register entry. Idempotent by `payment_id`.
pub fn pay_vendor_bill(
    ws: &BooksWorkspace,
    req: impl Into<PayBillV2Request>,
) -> ErpResult<SubledgerSettlementPosting> {
    let req: PayBillV2Request = req.into();
    ws.post_events(|| prepare_bill_payment(ws, &req))
}

fn prepare_bill_payment(
    ws: &BooksWorkspace,
    req: &PayBillV2Request,
) -> ErpResult<(SubledgerSettlementPosting, Vec<EventEnvelope>)> {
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

    let issue_check = req.issue_check || req.payment_method.as_deref()
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("check"));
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

        let checks = crate::checks::list_checks(ws)?;
        let check = checks.iter().find(|c| c.journal_entry_id == je_id);
        if issue_check != check.is_some() || check.is_some_and(|c| {
            req.check_number.as_deref().map(str::trim).filter(|n| !n.is_empty())
                .is_some_and(|n| c.check_number != n)
        }) {
            return Err(ErpError::Validation("The original payment used different check details.".into()));
        }
        let engine = build_finance_engine(ws)?;
        let open_item = engine
            .open_ap_items(ws.store(), ws.company(), NaiveDate::MAX)?
            .into_iter()
            .find(|i| i.invoice_id == internal_id);
        let (rem_amt, rem_fn) = open_item
            .map(|i| (i.open_amount, i.open_functional_amount))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let posted = SubledgerSettlementPosting {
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
        };
        return Ok((posted, Vec::new()));
    }

    let engine = build_finance_engine(ws)?;
    let fn_ccy = ws.currency();
    let open_bill_ccy = engine
        .open_ap_items(ws.store(), ws.company(), NaiveDate::MAX)?
        .into_iter()
        .find(|i| i.invoice_id == internal_id)
        .map(|i| i.currency);
    let pay_ccy = req.currency.or(open_bill_ccy).unwrap_or(fn_ccy);
    let pay_fx = match req.fx_rate_to_functional {
        Some(r) => {
            if r <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "fx_rate_to_functional must be positive".into(),
                ));
            }
            if pay_ccy == fn_ccy && r != Decimal::ONE {
                return Err(ErpError::Validation(format!(
                    "fx_rate_to_functional must be 1 for functional currency {fn_ccy}"
                )));
            }
            r
        }
        None => {
            if pay_ccy != fn_ccy {
                return Err(ErpError::Validation(format!(
                    "fx_rate_to_functional is required when paying a bill in {pay_ccy} (functional currency is {fn_ccy})"
                )));
            }
            Decimal::ONE
        }
    };
    let pay_acct_code = pay_acct.code.clone();
    let ap_req = ApPaymentRequest {
        payment_id: pay_id.to_string(),
        company: ws.company().clone(),
        invoice_id: internal_id.clone(),
        payment_date: req.date,
        amount: round_ccy(req.amount, pay_ccy),
        currency: pay_ccy,
        fx_rate_to_functional: pay_fx,
        cash_account: Some(pay_acct.code),
        reference: if req.reference.trim().is_empty() {
            pay_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
    };
    let (posted, mut events) = engine.prepare_ap_payment(ws.store(), &actor, &ap_req)?;
    if issue_check {
        events.push(crate::checks::bill_payment_check(ws, &actor.id, req, &posted, pay_acct_code)?);
    }
    Ok((posted, events))
}

/// Records a vendor credit note and optionally applies it to an open bill.
pub fn record_vendor_credit(
    ws: &BooksWorkspace,
    req: RecordVendorCreditRequest,
) -> ErpResult<BooksBill> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.bills.credit")?;
    ws.post_events(|| prepare_vendor_credit(ws, &actor, &req))
}

fn prepare_vendor_credit(
    ws: &BooksWorkspace,
    actor: &Actor,
    req: &RecordVendorCreditRequest,
) -> ErpResult<(BooksBill, Vec<EventEnvelope>)> {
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
    let (posted, mut events) = engine.prepare_ap_invoice(
        ws.store(),
        actor,
        &credit_inv,
        ws.currency(),
        Some(offset.code.clone()),
    )?;

    if let Some(target_bill) = &req.apply_to_bill_id {
        let target = resolve_bill_internal_id(ws, target_bill, Some(&req.vendor_id))?;
        // Finance must see the new credit when checking both balances and their histories.
        let staged = InMemoryEventStore::fork_from(ws.store())?;
        staged.append(&events)?;
        let start = staged.latest_seq()?;
        engine.apply_credit_note(
            &staged,
            actor,
            SubledgerKind::Ap,
            ws.company(),
            &internal_credit_id,
            &target,
            amt,
            req.date,
        )?;
        events.extend(staged.query(&EventFilter {
            since_seq: Some(start),
            ..Default::default()
        })?);
    }

    let bill = BooksBill {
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
        currency: Some(ws.currency()),
        fx_rate_to_functional: Some(Decimal::ONE),
        functional_amount: Some(-amt),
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
    };
    Ok((bill, events))
}

/// Returns all vendor bills with live open/overdue balances from `bomcad-finance` verified against GL `2100`.
pub fn list_vendor_bills(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<VendorBillsReport> {
    let engine = build_finance_engine(ws)?;
    let reversed = engine.reversed_entry_ids_as_of(ws.store(), ws.company(), as_of)?;
    let open_items = engine.open_ap_items(ws.store(), ws.company(), as_of)?;
    let active_revals = engine.active_revaluation_deltas(ws.store(), ws.company(), as_of)?;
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
        let (open_amt, open_fn, days_past, bucket, status, ccy, fx_rate) =
            match open_map.get(&m.internal_bill_id) {
                Some(it) => {
                    let st = if it.days_past_due > 0 {
                        "overdue"
                    } else if it.open_amount < m.amount {
                        "partial"
                    } else {
                        "open"
                    };
                    let reval = active_revals
                        .get(&(SubledgerKind::Ap, m.internal_bill_id.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    (
                        it.open_amount,
                        it.open_functional_amount + reval,
                        it.days_past_due,
                        it.bucket,
                        st.to_string(),
                        Some(it.currency),
                        Some(it.booking_fx_rate),
                    )
                }
                None if reversed.contains(&m.journal_entry_id) => (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    0,
                    AgingBucket::Current,
                    "voided".to_string(),
                    m.currency,
                    m.fx_rate_to_functional,
                ),
                None => (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    0,
                    AgingBucket::Current,
                    "paid".to_string(),
                    m.currency,
                    m.fx_rate_to_functional,
                ),
            };
        total_open += open_fn;
        if days_past > 0 && open_fn > Decimal::ZERO {
            total_overdue += open_fn;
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
            currency: ccy.or(Some(ws.currency())),
            fx_rate_to_functional: fx_rate.or(Some(Decimal::ONE)),
            functional_amount: m.functional_amount.or(Some(m.amount)),
            status,
            days_past_due: days_past,
            aging_bucket: bucket,
            journal_entry_id: m.journal_entry_id,
            attachment_id: m.attachment_id,
            lines: m.lines,
        });
    }

    // Also include any open AP subledger items posted directly via `bomcad-finance` / Copilot 3-way match.
    for (id, it) in open_map {
        if seen_ids.contains(&id) {
            continue;
        }
        let reval = active_revals
            .get(&(SubledgerKind::Ap, id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let open_fn = it.open_functional_amount + reval;
        total_open += open_fn;
        if it.days_past_due > 0 && open_fn > Decimal::ZERO {
            total_overdue += open_fn;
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
            currency: Some(it.currency),
            fx_rate_to_functional: Some(it.booking_fx_rate),
            functional_amount: Some(it.original_functional_amount),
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
    let m = ws.company_details();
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

/// Request to revalue open foreign-currency AR and AP balances at month-end closing FX rates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FxRevalueRequest {
    pub period_end: NaiveDate,
    /// Closing rates keyed by ISO currency code (e.g. `{"EUR": "1.12"}`) to functional currency.
    pub rates: BTreeMap<String, String>,
    #[serde(default = "default_true_fx")]
    pub auto_reverse_next_period: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_true_fx() -> bool {
    true
}

/// Revalues all open foreign-currency AR/AP balances as of `req.period_end` using the supplied
/// closing rates, posting balanced `FX_UNREALIZED_GAIN_LOSS` entries (and an optional next-period
/// auto-reversal).
pub fn revalue_foreign_currency_balances(
    ws: &BooksWorkspace,
    req: FxRevalueRequest,
) -> ErpResult<bomcad_finance::FxRevaluationResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.fx.revalue")?;
    let engine = build_finance_engine(ws)?;
    let functional = ws.currency();
    let mut fx_table = bomcad_erp_core::FxTable::new();
    for (code_str, rate_str) in &req.rates {
        let from_ccy = Currency::new(code_str.trim())?;
        let rate: Decimal = rate_str.trim().parse().map_err(|_| {
            ErpError::Validation(format!(
                "invalid closing FX rate '{rate_str}' for currency '{code_str}'"
            ))
        })?;
        if rate <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "closing FX rate for '{from_ccy}' must be positive (got {rate})"
            )));
        }
        fx_table.add_rate(from_ccy, functional, rate, req.period_end, "books.fx.revalue")?;
    }
    engine.revalue_foreign_balances(
        ws.store(),
        &actor,
        ws.company(),
        req.period_end,
        &fx_table,
        req.auto_reverse_next_period,
    )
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
        let record = |payload| crate::dispatch::dispatch_json(&ws, "books.bills.record", payload);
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
                crate::dispatch::dispatch_json(
                    &ws,
                    "books.bills.record",
                    scanned_bill_payload("BILL-1", b"%PDF-1.7\nFirst scan\n%%EOF"),
                )
            });
            let second = scope.spawn(|| {
                start.wait();
                crate::dispatch::dispatch_json(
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
    fn a_bill_settles_the_procurement_receipt_its_buyer_can_see() {
        use bomcad_procure::service::ProcureCaller;
        use bomcad_procure::service::orders::create_po;
        use bomcad_procure::service::receipts::receive_po;
        use bomcad_erp_core::PlantId;

        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("MFG1"),
            dir.path().join("attachments"),
            Some(BusinessProfile::HardwareD2c),
        )
        .unwrap();
        let owner_actor = Actor::system_admin("austin");
        let caller = ProcureCaller {
            actor: &owner_actor,
            display_name: "Austin",
            is_agent: false,
        };
        for (po, plant) in [("PO-1", "P1"), ("PO-2", "P2")] {
            create_po(
                &db,
                caller,
                serde_json::from_value(serde_json::json!({
                    "id": po, "company": "MFG1", "plant_id": plant, "vendor_id": "V-BOARDS",
                    "order_date": "2026-06-01",
                    "lines": [{"line_no": 1, "item_id": "BOARD", "unit_cost": "14.80", "qty_ordered": "100"}]
                }))
                .unwrap(),
            )
            .unwrap();
            receive_po(
                &db,
                caller,
                po,
                serde_json::from_value(serde_json::json!({
                    "company": "MFG1", "receipt_id": format!("GR-{po}"), "posting_date": "2026-06-02",
                    "lines": [{"po_line_no": 1, "quantity_received": "100"}]
                }))
                .unwrap(),
            )
            .unwrap();
        }

        let mut buyer = Actor::system_admin("buyer");
        buyer.allowed_plants = vec![PlantId::new("P1")];
        let seen = list_goods_received(&ws, &buyer).unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].receipt.gr_id, "GR-PO-1");
        assert_eq!(seen[0].clearing, dec("1480.00"));

        let bill = record_vendor_bill(
            &ws,
            serde_json::from_value::<RecordBillV2Request>(serde_json::json!({
                "bill_id": "INV-7731", "date": "2026-06-05", "vendor_id": "V-BOARDS", "vendor_name": "",
                "receipt_id": "GR-PO-1",
                "lines": [{"account_code": "2110", "amount": "1485.00"}],
                "sign_off": owner()
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(bill.vendor_name, "V-BOARDS");
        assert_eq!(bill.amount, dec("1485.00"));
        let balance = |code: &str| {
            crate::accounts::list_accounts(&ws, d(2026, 6, 30))
                .unwrap()
                .into_iter()
                .find(|account| account.code.as_str() == code)
                .map(|account| account.balance)
                .unwrap_or_default()
        };
        assert_eq!(balance("2110"), dec("1480.00"), "the second receipt still waits for its bill");
        assert_eq!(balance("5100"), dec("5.00"));

        let unseen = record_vendor_bill(
            &ws,
            serde_json::from_value::<RecordBillV2Request>(serde_json::json!({
                "bill_id": "INV-7732", "date": "2026-06-05", "vendor_id": "V-BOARDS",
                "receipt_id": "GR-PO-9", "amount": "10.00", "sign_off": owner()
            }))
            .unwrap(),
        );
        assert!(unseen.is_err());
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

}

#[cfg(test)]
mod payables;

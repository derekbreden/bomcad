use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_compliance::us_tax::TaxableCategory;
use bomcad_erp_core::{
    AccountCode, AccountType, CustomerId, DimensionTags, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, InvoiceKind, JournalEntry, JournalLine, LotId, PartId,
    PartyTaxInfo, PlantId, Qty, SerialNo, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit,
    UnitCost, accounts,
};
use bomcad_finance::{
    AgingBucket, ArCreditRefundRequest, ArReceiptRequest, SubledgerDistributionLine, SubledgerKind,
    SubledgerSettlementPosting,
};
use bomcad_ledger::{
    InventoryClass, LayerDelta, LedgerPolicy, LedgerService, MovementRequest, MovementType,
    PartValuationConfig, StockBucket, StockEventPayload, StockKey, StockLedger, ValuationMethod,
};
use bomcad_master::{
    MasterStore, QuoteEstimateRecord, QuoteLineRecord, QuoteMode, QuoteQtyBreakOption, QuoteStatus,
};

use crate::accounts::{
    AccountRole, CreateAccountV2Request, build_finance_engine, create_account,
    find_existing_journal, load_accounts_catalog, require_active_account, resolve_account_by_role,
    small_biz_accounts,
};
use crate::purchasing::company_party_info;
use crate::tax_payroll::{BoundedUsTaxV2Request, calculate_bounded_us_tax_v2};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, DEFAULT_PLANT, DEFAULT_STORAGE_LOCATION, date_to_utc,
    de_decimal_flex, de_opt_decimal_flex, de_opt_unit_flex, round_ccy,
};
use crate::vault::BooksWorkspace;

fn default_unit_ea() -> Unit {
    Unit::Ea
}

/// Single component line in a multi-component BOM production build (e.g. Priya's 8-part gizmo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildComponentInput {
    pub part_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty_per_unit: Decimal,
    #[serde(default, deserialize_with = "de_opt_unit_flex")]
    pub unit: Option<Unit>,
}

/// Persisted component issue detail inside a [`BooksBuildRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksBuildComponent {
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per_unit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_qty_issued: Decimal,
    #[serde(default = "default_unit_ea")]
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub material_cost: Decimal,
    pub issue_journal_id: String,
}

/// Recorded serialized hardware build linking component lot(s), conversion costs, scrap, revision,
/// serials, and true fully burdened FIFO unit cost.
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<BooksBuildComponent>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub labor_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub overhead_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub outside_process_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_build_cost: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_issue_journal_ids: Vec<String>,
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

/// Extended v2 build request supporting BOTH legacy single-component payloads AND multi-component
/// BOMs (`components: Vec<BuildComponentInput>`) + direct `labor_cost`, `overhead_cost`,
/// `outside_process_cost`, and `scrap_qty`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordBuildV2Request {
    pub work_order_id: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub component_part: String,
    #[serde(default)]
    pub component_lot: String,
    #[serde(default)]
    pub components: Vec<BuildComponentInput>,
    #[serde(default)]
    pub finished_part: String,
    #[serde(default)]
    pub revision: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub units: Decimal,
    #[serde(default = "default_one", deserialize_with = "de_decimal_flex")]
    pub component_qty_per_unit: Decimal,
    #[serde(default)]
    pub serials: Vec<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub labor_cost: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub overhead_cost: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub outside_process_cost: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub scrap_qty: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordBuildRequest> for RecordBuildV2Request {
    fn from(r: RecordBuildRequest) -> Self {
        Self {
            work_order_id: r.work_order_id,
            date: r.date,
            component_part: r.component_part,
            component_lot: r.component_lot,
            components: Vec::new(),
            finished_part: r.finished_part,
            revision: r.revision,
            units: r.units,
            component_qty_per_unit: r.component_qty_per_unit,
            serials: r.serials,
            labor_cost: None,
            overhead_cost: None,
            outside_process_cost: None,
            scrap_qty: None,
            sign_off: r.sign_off,
        }
    }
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

/// Pricing structure of a customer estimate (`standard` sums lines; `qty_breaks` keeps mutually
/// exclusive quantity-tier options separate so they are NEVER summed together).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimateMode {
    #[default]
    Standard,
    QtyBreaks,
}

/// Standalone pricing tier summary for `EstimateMode::QtyBreaks` estimates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstimateOptionTotal {
    pub option_index: usize,
    pub option_label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub extended_total: Decimal,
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

/// Extended v2 estimate/invoice line supporting per-line `revenue_account` (mixed product + NRE),
/// negative deduction lines mapped to `deduction_expense_account` (Cargill grain settlements),
/// `dimensions`, and `option_label` for `qty_breaks` quotes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLineV2 {
    #[serde(default)]
    pub part_id: String,
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub is_service: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deduction_expense_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_label: Option<String>,
}

impl From<InvoiceLineInput> for InvoiceLineV2 {
    fn from(l: InvoiceLineInput) -> Self {
        Self {
            part_id: l.part_id,
            description: l.description,
            quantity: l.quantity,
            unit_price: l.unit_price,
            is_service: l.is_service,
            revenue_account: None,
            deduction_expense_account: None,
            dimensions: None,
            option_label: None,
        }
    }
}

impl InvoiceLineV2 {
    pub fn to_basic(&self) -> InvoiceLineInput {
        InvoiceLineInput {
            part_id: self.part_id.clone(),
            description: self.description.clone(),
            quantity: self.quantity,
            unit_price: self.unit_price,
            is_service: self.is_service,
        }
    }
}

/// Customer estimate (non-posting until converted to one or more invoices).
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
    #[serde(default)]
    pub mode: EstimateMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub converted_invoice_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_details: Vec<InvoiceLineV2>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub option_totals: Vec<EstimateOptionTotal>,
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

/// Extended v2 estimate request supporting `mode: "standard" | "qty_breaks"` and rich v2 lines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateEstimateV2Request {
    pub estimate_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(default)]
    pub mode: EstimateMode,
    pub lines: Vec<InvoiceLineV2>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub estimated_tax: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreateEstimateRequest> for CreateEstimateV2Request {
    fn from(r: CreateEstimateRequest) -> Self {
        Self {
            estimate_id: r.estimate_id,
            date: r.date,
            valid_until: r.valid_until,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            mode: EstimateMode::Standard,
            lines: r.lines.into_iter().map(Into::into).collect(),
            estimated_tax: r.estimated_tax,
            sign_off: r.sign_off,
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_details: Vec<InvoiceLineV2>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub gross_revenue: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_deductions: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_country: Option<String>,
    #[serde(default)]
    pub marketplace_facilitator: bool,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub amount_paid: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub deposit_credit_applied: Decimal,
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

/// Extended v2 customer invoice request supporting auto-copy from `estimate_id`, `customer_po`,
/// negative deduction lines mapped to `deduction_expense_account` (grain settlements), per-line
/// `revenue_account` (mixed product + NRE), and per-line `dimensions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInvoiceV2Request {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default)]
    pub lines: Vec<InvoiceLineV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub tax_note: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreateInvoiceRequest> for CreateInvoiceV2Request {
    fn from(r: CreateInvoiceRequest) -> Self {
        Self {
            invoice_id: r.invoice_id,
            date: r.date,
            due_date: r.due_date,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            shipment_id: r.shipment_id,
            estimate_id: r.estimate_id,
            selected_option_index: None,
            customer_po: None,
            revenue_account: r.revenue_account,
            lines: r.lines.into_iter().map(Into::into).collect(),
            dimensions: None,
            tax_amount: r.tax_amount,
            tax_note: r.tax_note,
            sign_off: r.sign_off,
        }
    }
}

/// Extended v3 customer invoice request persisting full customer ship-to address (`state`/`city`/
/// `postal_code`), 50-state `bomcad-compliance` sales tax auto-calculation (incl. NE/KS/MO),
/// marketplace-facilitator exemption tagging, and direct verified payment checkout link storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInvoiceV3Request {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default)]
    pub lines: Vec<InvoiceLineV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub tax_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_country: Option<String>,
    /// True when sold through a marketplace facilitator (Amazon/Etsy/eBay) that collects & remits tax.
    #[serde(default)]
    pub marketplace_facilitator: bool,
    /// When true and `tax_amount` is omitted, calculates destination tax via `bomcad-compliance`.
    #[serde(default)]
    pub auto_calculate_tax: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_category: Option<TaxableCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default)]
    pub nexus_states: Vec<String>,
    /// Optional verified live HTTPS payment checkout URL to persist directly on the invoice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_link_url: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreateInvoiceV2Request> for CreateInvoiceV3Request {
    fn from(r: CreateInvoiceV2Request) -> Self {
        Self {
            invoice_id: r.invoice_id,
            date: r.date,
            due_date: r.due_date,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            shipment_id: r.shipment_id,
            estimate_id: r.estimate_id,
            selected_option_index: r.selected_option_index,
            customer_po: r.customer_po,
            revenue_account: r.revenue_account,
            lines: r.lines,
            dimensions: r.dimensions,
            tax_amount: r.tax_amount,
            tax_note: r.tax_note,
            ship_to_street: None,
            ship_to_city: None,
            ship_to_state: None,
            ship_to_postal_code: None,
            ship_to_country: None,
            marketplace_facilitator: false,
            auto_calculate_tax: false,
            item_category: None,
            exemption_certificate_id: None,
            nexus_states: Vec::new(),
            payment_link_url: None,
            sign_off: r.sign_off,
        }
    }
}

impl From<CreateInvoiceRequest> for CreateInvoiceV3Request {
    fn from(r: CreateInvoiceRequest) -> Self {
        CreateInvoiceV2Request::from(r).into()
    }
}

/// Extended v4 customer invoice request adding optional `deposit_credit_applied` and
/// `deferred_revenue_account` (defaults to `2400`) so customer deposit credits are immediately
/// applied against AR (`Dr 2400 Deferred Revenue / Cr 1200 AR`) at invoice creation time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInvoiceV4Request {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default)]
    pub lines: Vec<InvoiceLineV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub tax_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_country: Option<String>,
    #[serde(default)]
    pub marketplace_facilitator: bool,
    #[serde(default)]
    pub auto_calculate_tax: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_category: Option<TaxableCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default)]
    pub nexus_states: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_link_url: Option<String>,
    /// Optional customer deposit credit applied on creation (`Dr 2400 Deferred Revenue / Cr 1200 AR`).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub deposit_credit_applied: Option<Decimal>,
    /// Optional Deferred Revenue liability account override (defaults to `2400`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_revenue_account: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreateInvoiceV3Request> for CreateInvoiceV4Request {
    fn from(r: CreateInvoiceV3Request) -> Self {
        Self {
            invoice_id: r.invoice_id,
            date: r.date,
            due_date: r.due_date,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            shipment_id: r.shipment_id,
            estimate_id: r.estimate_id,
            selected_option_index: r.selected_option_index,
            customer_po: r.customer_po,
            revenue_account: r.revenue_account,
            lines: r.lines,
            dimensions: r.dimensions,
            tax_amount: r.tax_amount,
            tax_note: r.tax_note,
            ship_to_street: r.ship_to_street,
            ship_to_city: r.ship_to_city,
            ship_to_state: r.ship_to_state,
            ship_to_postal_code: r.ship_to_postal_code,
            ship_to_country: r.ship_to_country,
            marketplace_facilitator: r.marketplace_facilitator,
            auto_calculate_tax: r.auto_calculate_tax,
            item_category: r.item_category,
            exemption_certificate_id: r.exemption_certificate_id,
            nexus_states: r.nexus_states,
            payment_link_url: r.payment_link_url,
            deposit_credit_applied: None,
            deferred_revenue_account: None,
            sign_off: r.sign_off,
        }
    }
}

impl From<CreateInvoiceV2Request> for CreateInvoiceV4Request {
    fn from(r: CreateInvoiceV2Request) -> Self {
        CreateInvoiceV3Request::from(r).into()
    }
}

impl From<CreateInvoiceRequest> for CreateInvoiceV4Request {
    fn from(r: CreateInvoiceRequest) -> Self {
        CreateInvoiceV3Request::from(r).into()
    }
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
    /// Verified live HTTPS checkout URL returned by a configured payment processor
    /// (e.g. Stripe or Square via `/api/v2/tenants/{tenant}/integrations/payments/link`).
    /// When omitted, [`create_payment_link`] fails closed with `INTEGRATION_NOT_CONFIGURED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_checkout_url: Option<String>,
    /// Optional payment provider label (e.g. `"stripe"`, `"square"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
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

/// Extended v2 customer payment request supporting optional `tip_amount` (credited to `2250` Crew
/// Tips Payable or `4350` Tips Revenue) and optional `deposit_to_account` (default `1100`,
/// supporting `1120` Undeposited Funds for multi-check mobile deposits and `1150` Processor Clearing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerPaymentV2Request {
    pub payment_id: String,
    pub invoice_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default = "default_checking", alias = "deposit_to_account")]
    pub deposit_account: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tip_amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_account: Option<String>,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordCustomerPaymentRequest> for RecordCustomerPaymentV2Request {
    fn from(r: RecordCustomerPaymentRequest) -> Self {
        Self {
            payment_id: r.payment_id,
            invoice_id: r.invoice_id,
            date: r.date,
            amount: r.amount,
            deposit_account: r.deposit_account,
            tip_amount: None,
            tip_account: None,
            reference: r.reference,
            sign_off: r.sign_off,
        }
    }
}

fn default_processor_clearing() -> String {
    small_biz_accounts::PROCESSOR_CLEARING.to_string()
}

fn default_fg_dest() -> String {
    "fg".to_string()
}

/// Optional RMA inventory restock payload on a customer credit memo returning goods to `1320` FG
/// or `1340` Quarantine with exact FIFO COGS reversal (`Cr 5000`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RmaRestockInput {
    pub part_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    /// `"fg"` / `"1320"` / `"unrestricted"` (default) OR `"quarantine"` / `"1340"`.
    #[serde(default = "default_fg_dest")]
    pub destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipment_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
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

/// Extended v2 customer credit memo request debiting the originating line's `revenue_account`
/// (never hardcoded `4000`), with optional `rma_restock` (`1320` FG or `1340` Quarantine + FIFO
/// COGS reversal) and optional direct cash refund (`refund_from_account`, e.g. `1100`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerCreditV2Request {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rma_restock: Option<RmaRestockInput>,
    #[serde(
        default,
        alias = "direct_refund_account",
        skip_serializing_if = "Option::is_none"
    )]
    pub refund_from_account: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordCustomerCreditRequest> for RecordCustomerCreditV2Request {
    fn from(r: RecordCustomerCreditRequest) -> Self {
        Self {
            credit_id: r.credit_id,
            date: r.date,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            amount: r.amount,
            tax_amount: r.tax_amount,
            description: r.description,
            apply_to_invoice_id: r.apply_to_invoice_id,
            revenue_account: None,
            rma_restock: None,
            refund_from_account: None,
            sign_off: r.sign_off,
        }
    }
}

/// Extended v3 customer credit / RMA request supporting `$0.00` warranty exchange RMAs
/// (`is_warranty_exchange: true` with `amount == 0`): quarantines returned units in `1340`,
/// optionally scraps defective stock or ships a `$0.00` FIFO replacement unit from `1320` FG
/// directly to `5620 Warranty & RMA Expense`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerCreditV3Request {
    pub credit_id: String,
    pub date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_to_invoice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rma_restock: Option<RmaRestockInput>,
    #[serde(
        default,
        alias = "direct_refund_account",
        skip_serializing_if = "Option::is_none"
    )]
    pub refund_from_account: Option<String>,
    /// True for a `$0.00` warranty replacement exchange (skips AR credit note when `grand == 0`).
    #[serde(default)]
    pub is_warranty_exchange: bool,
    /// When true on a warranty return into `1340`, immediately writes off defective quarantined unit to `5620`.
    #[serde(default)]
    pub scrap_returned_unit: bool,
    /// Optional replacement finished part shipped out of `1320` FG (`Dr 5620 / Cr 1320`) on warranty exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_part_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub replacement_quantity: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warranty_expense_account: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordCustomerCreditV2Request> for RecordCustomerCreditV3Request {
    fn from(r: RecordCustomerCreditV2Request) -> Self {
        Self {
            credit_id: r.credit_id,
            date: r.date,
            customer_id: r.customer_id,
            customer_name: r.customer_name,
            amount: r.amount,
            tax_amount: r.tax_amount,
            description: r.description,
            apply_to_invoice_id: r.apply_to_invoice_id,
            revenue_account: r.revenue_account,
            rma_restock: r.rma_restock,
            refund_from_account: r.refund_from_account,
            is_warranty_exchange: false,
            scrap_returned_unit: false,
            replacement_part_id: None,
            replacement_quantity: None,
            replacement_lot_id: None,
            replacement_serial_no: None,
            warranty_expense_account: None,
            sign_off: r.sign_off,
        }
    }
}

impl From<RecordCustomerCreditRequest> for RecordCustomerCreditV3Request {
    fn from(r: RecordCustomerCreditRequest) -> Self {
        RecordCustomerCreditV2Request::from(r).into()
    }
}

/// Request for a dedicated `$0.00` warranty exchange RMA (`books.rma.warranty_exchange`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarrantyRmaExchangeRequest {
    #[serde(alias = "credit_id")]
    pub rma_id: String,
    pub date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_invoice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rma_restock: Option<RmaRestockInput>,
    #[serde(default)]
    pub scrap_returned_unit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_part_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub replacement_quantity: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warranty_expense_account: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Persisted customer deposit / prepaid seasonal retainer (`2400 Deferred Revenue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerDepositRecognitionRecord {
    pub recognition_id: String,
    pub deposit_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub offset_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_invoice_id: Option<String>,
    pub memo: String,
    pub journal_entry_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerDepositRecord {
    pub deposit_id: String,
    pub date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub recognized_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_amount: Decimal,
    pub status: String,
    pub deposit_account: AccountCode,
    pub deferred_revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_revenue_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_order_id: Option<String>,
    pub description: String,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recognitions: Vec<CustomerDepositRecognitionRecord>,
}

/// Request to record an unearned customer deposit / pre-order / seasonal retainer (`Dr 1100|1150 / Cr 2400`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCustomerDepositRequest {
    pub deposit_id: String,
    pub date: NaiveDate,
    pub customer_id: String,
    #[serde(default)]
    pub customer_name: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default = "default_checking", alias = "deposit_to_account")]
    pub deposit_account: String,
    #[serde(
        default,
        alias = "liability_account",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_order_id: Option<String>,
    #[serde(default, alias = "memo")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to recognize deferred revenue (`Dr 2400 / Cr 4000|4300`) OR apply a deposit against
/// an open customer invoice (`Dr 2400 / Cr 1200 AR`). Enforces an over-application guard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecognizeCustomerDepositRequest {
    #[serde(default)]
    pub recognition_id: String,
    pub deposit_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(
        default,
        alias = "invoice_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub apply_to_invoice_id: Option<String>,
    #[serde(default, alias = "description")]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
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

/// Records a single-component or multi-component BOM serialized hardware build using real
/// `LedgerService` (`261` component issues into `1310` WIP, optional direct labor `5200` /
/// overhead `5210` / outside processing `5020` absorption + `5120` scrap relief, and `101-WO`
/// serialized FG receipts into `1320`). Keeps `StockLedger::reconcile()` exact to `0.00`.
/// Idempotent by `work_order_id`.
pub fn record_build(
    ws: &BooksWorkspace,
    req: impl Into<RecordBuildV2Request>,
) -> ErpResult<BooksBuildRecord> {
    let req = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.builds.record")?;
    let wo_id = req.work_order_id.trim();
    if wo_id.is_empty() {
        return Err(ErpError::Validation("work_order_id must not be empty".into()));
    }
    if req.units <= Decimal::ZERO {
        return Err(ErpError::Validation("build units must be positive".into()));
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

    let ccy = ws.currency();
    let labor_cost = round_ccy(req.labor_cost.unwrap_or(Decimal::ZERO), ccy);
    let overhead_cost = round_ccy(req.overhead_cost.unwrap_or(Decimal::ZERO), ccy);
    let outside_process_cost = round_ccy(req.outside_process_cost.unwrap_or(Decimal::ZERO), ccy);
    let scrap_qty = req.scrap_qty.unwrap_or(Decimal::ZERO);
    if labor_cost < Decimal::ZERO
        || overhead_cost < Decimal::ZERO
        || outside_process_cost < Decimal::ZERO
        || scrap_qty < Decimal::ZERO
    {
        return Err(ErpError::Validation(
            "labor_cost, overhead_cost, outside_process_cost, and scrap_qty cannot be negative"
                .into(),
        ));
    }

    // Normalize BOM components (multi-component OR legacy single component).
    let raw_components: Vec<BuildComponentInput> = if !req.components.is_empty() {
        req.components.clone()
    } else {
        if req.component_part.trim().is_empty() {
            return Err(ErpError::Validation(
                "component_part or components list is required".into(),
            ));
        }
        if req.component_qty_per_unit <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "component_qty_per_unit must be positive".into(),
            ));
        }
        vec![BuildComponentInput {
            part_id: req.component_part.trim().to_string(),
            lot_id: {
                let l = req.component_lot.trim();
                if l.is_empty() { None } else { Some(l.to_string()) }
            },
            qty_per_unit: req.component_qty_per_unit,
            unit: None,
        }]
    };
    for (idx, c) in raw_components.iter().enumerate() {
        if c.part_id.trim().is_empty() || c.qty_per_unit <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "build '{}' component {} requires non-empty part_id and positive qty_per_unit",
                wo_id,
                idx + 1
            )));
        }
    }

    let primary_comp_part = PartId::new(raw_components[0].part_id.trim());
    let primary_comp_lot = LotId::new(
        raw_components[0]
            .lot_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(""),
    );
    let fg_part = if req.finished_part.trim().is_empty() {
        PartId::new(format!("{}-UNIT", primary_comp_part.as_str()))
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
            && existing.component_part == primary_comp_part
            && existing.component_lot == primary_comp_lot
            && existing.finished_part == fg_part
            && existing.revision == rev
            && existing.units_built == req.units
            && existing.component_qty_per_unit == raw_components[0].qty_per_unit
            && existing.serials == serials
            && existing.labor_cost == labor_cost
            && existing.overhead_cost == overhead_cost
            && existing.outside_process_cost == outside_process_cost
            && existing.scrap_qty == scrap_qty
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "work order '{wo_id}' already exists with different build details"
        )));
    }

    // Project current StockLedger to inherit each component's real stock base_unit (e.g. Unit::In).
    let cur_ledger = StockLedger::project(ws.store(), ws.company())?;
    let mut part_units: BTreeMap<PartId, Unit> = BTreeMap::new();
    for pos in cur_ledger.non_zero_positions() {
        part_units.entry(pos.key.part_id.clone()).or_insert(pos.base_unit);
    }

    let mut policy = LedgerPolicy::new(ccy)
        .with_writer(BOOKS_WRITER_ID)
        .with_part(PartValuationConfig::new(
            fg_part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            ccy,
        ));

    // Step 1: Issue every BOM component into WIP (`261`: Dr 1310 WIP / Cr 1300 Raw Inventory)
    // covering BOTH good `units` AND `scrap_qty` started.
    let total_started_units = req.units + scrap_qty;
    let mut total_material_cost = Decimal::ZERO;
    let mut built_components: Vec<BooksBuildComponent> = Vec::with_capacity(raw_components.len());
    let mut all_issue_je_ids: Vec<String> = Vec::new();

    for comp in &raw_components {
        let comp_part = PartId::new(comp.part_id.trim());
        let comp_lot = comp
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new);
        let comp_unit = comp
            .unit
            .or_else(|| part_units.get(&comp_part).copied())
            .unwrap_or(Unit::Ea);
        policy.register_part(PartValuationConfig::new(
            comp_part.clone(),
            comp_unit,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            ccy,
        ));
        let total_comp_qty = total_started_units * comp.qty_per_unit;
        let mut issue_req = MovementRequest::goods_issue_to_order(
            ws.company().clone(),
            PlantId::new(DEFAULT_PLANT),
            StorageLocation::new(DEFAULT_STORAGE_LOCATION),
            comp_part.clone(),
            Qty::new(total_comp_qty, comp_unit),
            req.date,
            wo_id,
        );
        issue_req.lot_id = comp_lot.clone();
        let issue_res = LedgerService::post_movement(ws.store(), &actor, &policy, issue_req)?;
        let mat_cost = issue_res.total_value.amount;
        let je_id = issue_res
            .journal_entry
            .as_ref()
            .map(|j| j.id.clone())
            .unwrap_or_default();
        total_material_cost += mat_cost;
        if !je_id.is_empty() {
            all_issue_je_ids.push(je_id.clone());
        }
        built_components.push(BooksBuildComponent {
            part_id: comp_part,
            lot_id: comp_lot,
            qty_per_unit: comp.qty_per_unit,
            total_qty_issued: total_comp_qty,
            unit: comp_unit,
            material_cost: mat_cost,
            issue_journal_id: je_id,
        });
    }

    // Step 1b: Absorb direct labor (5200), machine overhead (5210), and outside processing (5020)
    // into 1310 WIP paired with a canonical StockEventPayload (`wip_delta = +conversion_cost`)
    // so StockLedger::reconcile() stays exact to 0.00!
    let conversion_cost = labor_cost + overhead_cost + outside_process_cost;
    if conversion_cost > Decimal::ZERO {
        let engine = build_finance_engine(ws)?;
        let mut abs_lines = vec![
            JournalLine::debit(
                accounts::INVENTORY_WIP,
                conversion_cost,
                ccy,
                format!("WIP conversion cost absorption {wo_id}"),
            )
            .with_part(Some(fg_part.clone()), None),
        ];
        if labor_cost > Decimal::ZERO {
            abs_lines.push(JournalLine::credit(
                accounts::DIRECT_LABOR_APPLIED,
                labor_cost,
                ccy,
                format!("Direct labor applied to {wo_id}"),
            ));
        }
        if overhead_cost > Decimal::ZERO {
            abs_lines.push(JournalLine::credit(
                accounts::MACHINE_OVERHEAD_APPLIED,
                overhead_cost,
                ccy,
                format!("Machine overhead applied to {wo_id}"),
            ));
        }
        if outside_process_cost > Decimal::ZERO {
            abs_lines.push(JournalLine::credit(
                accounts::SUBCONTRACT_COGS,
                outside_process_cost,
                ccy,
                format!("Outside processing applied to {wo_id}"),
            ));
        }

        let stock_payload = StockEventPayload {
            movement_type: MovementType::GoodsIssueToOrder,
            sap_code: "261-CONV".to_string(),
            part_id: fg_part.clone(),
            posting_date: req.date,
            reference: format!("{wo_id}:CONV"),
            base_unit: Unit::Ea,
            base_qty: req.units,
            tx_qty: Qty::new(req.units, Unit::Ea),
            currency: ccy,
            valuation_method: ValuationMethod::Fifo,
            inventory_class: InventoryClass::Wip,
            total_value: conversion_cost,
            variance_account: None,
            variance_amount: None,
            source_key: None,
            dest_key: None,
            lot_id: None,
            serial_no: None,
            order_id: Some(wo_id.to_string()),
            wbs_id: None,
            partner_company: None,
            wip_delta: conversion_cost,
            layer_deltas: Vec::new(),
            reservation_deltas: Vec::new(),
            reason: Some("Labor, overhead, and outside-process WIP absorption".to_string()),
            journal_event_id: None,
            paired_event_id: None,
        };
        let mut stock_ev = EventEnvelope::new(
            ws.company().clone(),
            Some(PlantId::new(DEFAULT_PLANT)),
            &actor.id,
            BOOKS_WRITER_ID,
            "stock",
            format!("{wo_id}:CONV"),
            "stock.issued",
            serde_json::Value::Null,
        )
        .with_occurred_at(date_to_utc(req.date));
        let stock_ev_id = stock_ev.id;

        let conv_je = JournalEntry {
            id: format!("WIP-CONV-{wo_id}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("WO:{wo_id}:CONV"),
            source_event_id: Some(stock_ev_id),
            reverses_entry_id: None,
            lines: abs_lines,
            posted_by: actor.id.clone(),
        };
        let (posted_conv, je_ev) = engine.prepare_journal(ws.store(), &actor, conv_je)?;
        let mut stock_payload = stock_payload;
        stock_payload.journal_event_id = Some(je_ev.id);
        stock_ev.payload = serde_json::to_value(&stock_payload)?;
        ws.store().append(&[stock_ev, je_ev])?;
        all_issue_je_ids.push(posted_conv.entry.id);
    }

    // Step 1c: Relieve proportional scrap cost from WIP (`Dr 5120 / Cr 1310`) when `scrap_qty > 0`.
    let total_wip = total_material_cost + conversion_cost;
    let scrap_cost = if scrap_qty > Decimal::ZERO {
        round_ccy(total_wip * scrap_qty / total_started_units, ccy)
    } else {
        Decimal::ZERO
    };
    if scrap_cost > Decimal::ZERO {
        let engine = build_finance_engine(ws)?;
        let stock_payload = StockEventPayload {
            movement_type: MovementType::Scrap,
            sap_code: "551-WIP".to_string(),
            part_id: fg_part.clone(),
            posting_date: req.date,
            reference: format!("{wo_id}:SCRAP"),
            base_unit: Unit::Ea,
            base_qty: scrap_qty,
            tx_qty: Qty::new(scrap_qty, Unit::Ea),
            currency: ccy,
            valuation_method: ValuationMethod::Fifo,
            inventory_class: InventoryClass::Wip,
            total_value: scrap_cost,
            variance_account: Some(AccountCode::from(accounts::SCRAP_CYCLE_VARIANCE)),
            variance_amount: Some(scrap_cost),
            source_key: None,
            dest_key: None,
            lot_id: None,
            serial_no: None,
            order_id: Some(wo_id.to_string()),
            wbs_id: None,
            partner_company: None,
            wip_delta: -scrap_cost,
            layer_deltas: Vec::new(),
            reservation_deltas: Vec::new(),
            reason: Some(format!("Production scrap ({scrap_qty} units) on {wo_id}")),
            journal_event_id: None,
            paired_event_id: None,
        };
        let mut stock_ev = EventEnvelope::new(
            ws.company().clone(),
            Some(PlantId::new(DEFAULT_PLANT)),
            &actor.id,
            BOOKS_WRITER_ID,
            "stock",
            format!("{wo_id}:SCRAP"),
            "stock.scrapped",
            serde_json::Value::Null,
        )
        .with_occurred_at(date_to_utc(req.date));
        let stock_ev_id = stock_ev.id;

        let scrap_je = JournalEntry {
            id: format!("WIP-SCRAP-{wo_id}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("WO:{wo_id}:SCRAP"),
            source_event_id: Some(stock_ev_id),
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::SCRAP_CYCLE_VARIANCE,
                    scrap_cost,
                    ccy,
                    format!("Scrap variance ({scrap_qty} units) on {wo_id}"),
                ),
                JournalLine::credit(
                    accounts::INVENTORY_WIP,
                    scrap_cost,
                    ccy,
                    format!("Scrap relieved from WIP on {wo_id}"),
                )
                .with_part(Some(fg_part.clone()), None),
            ],
            posted_by: actor.id.clone(),
        };
        let (posted_scrap, je_ev) = engine.prepare_journal(ws.store(), &actor, scrap_je)?;
        let mut stock_payload = stock_payload;
        stock_payload.journal_event_id = Some(je_ev.id);
        stock_ev.payload = serde_json::to_value(&stock_payload)?;
        ws.store().append(&[stock_ev, je_ev])?;
        all_issue_je_ids.push(posted_scrap.entry.id);
    }

    // Step 2: Receive each serialized finished unit from WIP (`101-WO`: Dr 1320 FG / Cr 1310 WIP)
    // absorbing exact remaining good WIP cost so 1310 WIP clears to 0.00!
    let good_build_cost = total_wip - scrap_cost;
    let actual_unit_cost = round_ccy(good_build_cost / req.units, ccy);
    let fg_lot_opt = if primary_comp_lot.as_str().is_empty() {
        None
    } else {
        Some(primary_comp_lot.clone())
    };
    let mut allocated = Decimal::ZERO;
    let mut receipt_je_ids = Vec::with_capacity(serials.len());
    for (idx, sn) in serials.iter().enumerate() {
        let unit_val = if idx + 1 == serials.len() {
            good_build_cost - allocated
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
        fg_req.lot_id = fg_lot_opt.clone();
        fg_req.serial_no = Some(SerialNo::new(sn.clone()));
        fg_req.reference = format!("{wo_id}:{sn}");
        let fg_res = LedgerService::post_movement(ws.store(), &actor, &policy, fg_req)?;
        if let Some(j) = fg_res.journal_entry {
            receipt_je_ids.push(j.id);
        }
    }

    let issue_je_id = all_issue_je_ids.first().cloned().unwrap_or_default();
    let rec = BooksBuildRecord {
        work_order_id: wo_id.to_string(),
        date: req.date,
        component_part: primary_comp_part,
        component_lot: primary_comp_lot,
        finished_part: fg_part,
        revision: rev,
        units_built: req.units,
        component_qty_per_unit: raw_components[0].qty_per_unit,
        serials,
        total_material_cost,
        actual_unit_cost,
        issue_journal_id: issue_je_id,
        receipt_journal_ids: receipt_je_ids,
        components: built_components,
        labor_cost,
        overhead_cost,
        outside_process_cost,
        scrap_qty,
        scrap_cost,
        total_build_cost: good_build_cost,
        all_issue_journal_ids: all_issue_je_ids,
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
        if !build.component_lot.as_str().is_empty() {
            deliv.lot_id = Some(build.component_lot.clone());
        }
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

/// Creates a non-posting customer estimate supporting both `"standard"` additive lines and
/// `"qty_breaks"` mutually exclusive quantity-break quote tiers (never summed together!).
pub fn create_estimate(
    ws: &BooksWorkspace,
    req: impl Into<CreateEstimateV2Request>,
) -> ErpResult<BooksEstimate> {
    let req = req.into();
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
        sync_estimate_to_master(ws, &existing);
        return Ok(existing);
    }
    let ccy = ws.currency();
    let basic_lines: Vec<InvoiceLineInput> = req.lines.iter().map(InvoiceLineV2::to_basic).collect();
    let (subtotal, est_tax, total, option_totals) = match req.mode {
        EstimateMode::Standard => {
            let sub: Decimal = req
                .lines
                .iter()
                .map(|l| round_ccy(l.quantity * l.unit_price, ccy))
                .sum();
            let tax = round_ccy(req.estimated_tax.unwrap_or(Decimal::ZERO), ccy);
            (sub, tax, sub + tax, Vec::new())
        }
        EstimateMode::QtyBreaks => {
            // Mutually exclusive quantity tiers (e.g. Qty 1 / 5 / 10 / 25) MUST NEVER be summed!
            let opts: Vec<EstimateOptionTotal> = req
                .lines
                .iter()
                .enumerate()
                .map(|(idx, l)| {
                    let ext = round_ccy(l.quantity * l.unit_price, ccy);
                    EstimateOptionTotal {
                        option_index: idx,
                        option_label: l
                            .option_label
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format!("Qty {} — {}", l.quantity, l.description)),
                        quantity: l.quantity,
                        unit_price: l.unit_price,
                        extended_total: ext,
                    }
                })
                .collect();
            (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, opts)
        }
    };

    let est = BooksEstimate {
        estimate_id: est_id.to_string(),
        date: req.date,
        valid_until: req
            .valid_until
            .unwrap_or_else(|| req.date + chrono::Duration::days(30)),
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        lines: basic_lines,
        subtotal,
        estimated_tax: est_tax,
        total,
        status: "open".to_string(),
        converted_invoice_id: None,
        mode: req.mode,
        converted_invoice_ids: Vec::new(),
        line_details: req.lines,
        option_totals,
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
    sync_estimate_to_master(ws, &est);
    Ok(est)
}

/// Mirrors a Books customer estimate into unified [`MasterStore`] (`QuoteEstimateRecord`)
/// when running on a database-per-tenant [`TenantDb`]. Fails gracefully on standalone vaults
/// so Books estimates and Sales quotes stay unified without breaking standalone tests.
fn sync_estimate_to_master(ws: &BooksWorkspace, est: &BooksEstimate) {
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
    let est_id = est.estimate_id.trim();
    if est_id.is_empty() {
        return;
    }

    let ccy = ws.currency();
    let customer_id_str = if !est.customer_id.trim().is_empty() {
        est.customer_id.trim().to_string()
    } else if !est.customer_name.trim().is_empty() {
        est.customer_name.trim().to_string()
    } else {
        "WALK-IN".to_string()
    };

    let title = if !est.customer_name.trim().is_empty() {
        format!("Estimate {est_id} — {}", est.customer_name.trim())
    } else if let Some(first) = est.lines.first().filter(|l| !l.description.trim().is_empty()) {
        format!("Estimate {est_id} — {}", first.description.trim())
    } else {
        format!("Estimate {est_id}")
    };

    let mode = match est.mode {
        EstimateMode::Standard => QuoteMode::StandardLines,
        EstimateMode::QtyBreaks => QuoteMode::MutuallyExclusiveQtyBreaks,
    };

    let lines: Vec<QuoteLineRecord> = if !est.line_details.is_empty() {
        est.line_details
            .iter()
            .enumerate()
            .map(|(idx, l)| QuoteLineRecord {
                line_no: (idx + 1) as u32,
                item_id: {
                    let p = l.part_id.trim();
                    if p.is_empty() {
                        None
                    } else {
                        Some(PartId::new(p))
                    }
                },
                description: l.description.clone(),
                qty: l.quantity,
                unit: Unit::Ea,
                unit_price: l.unit_price,
                line_total: round_ccy(l.quantity * l.unit_price, ccy),
                taxable: !est.estimated_tax.is_zero(),
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            })
            .collect()
    } else {
        est.lines
            .iter()
            .enumerate()
            .map(|(idx, l)| QuoteLineRecord {
                line_no: (idx + 1) as u32,
                item_id: {
                    let p = l.part_id.trim();
                    if p.is_empty() {
                        None
                    } else {
                        Some(PartId::new(p))
                    }
                },
                description: l.description.clone(),
                qty: l.quantity,
                unit: Unit::Ea,
                unit_price: l.unit_price,
                line_total: round_ccy(l.quantity * l.unit_price, ccy),
                taxable: !est.estimated_tax.is_zero(),
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            })
            .collect()
    };

    let qty_options: Vec<QuoteQtyBreakOption> = est
        .option_totals
        .iter()
        .map(|opt| QuoteQtyBreakOption {
            option_id: format!("OPT-{}", opt.option_index + 1),
            label: opt.option_label.clone(),
            qty: opt.quantity,
            setup_fee: Decimal::ZERO,
            unit_price: opt.unit_price,
            total_price: opt.extended_total,
            lead_time_days: None,
            selected: false,
        })
        .collect();

    let mut converted_invoice_ids = est.converted_invoice_ids.clone();
    if let Some(ref inv_id) = est.converted_invoice_id
        && !inv_id.trim().is_empty()
        && !converted_invoice_ids.iter().any(|id| id == inv_id)
    {
        converted_invoice_ids.push(inv_id.clone());
    }

    let status = if est.status.eq_ignore_ascii_case("converted") || !converted_invoice_ids.is_empty()
    {
        QuoteStatus::Converted
    } else if est.status.eq_ignore_ascii_case("approved") {
        QuoteStatus::Approved
    } else if est.status.eq_ignore_ascii_case("declined") {
        QuoteStatus::Declined
    } else {
        QuoteStatus::Sent
    };

    let default_notes = if !est.customer_name.trim().is_empty() {
        Some(format!("Customer: {}", est.customer_name.trim()))
    } else {
        None
    };

    let _ = tenant_db.with_writer_tx(|tx| {
        let _ = MasterStore::init_schema(tx);
        match MasterStore::get::<QuoteEstimateRecord>(tx, est_id)? {
            Some(existing) => {
                let mut merged_invoices = existing.data.converted_invoice_ids;
                for inv_id in converted_invoice_ids {
                    if !merged_invoices.iter().any(|id| id == &inv_id) {
                        merged_invoices.push(inv_id);
                    }
                }
                let merged_status = if status == QuoteStatus::Converted
                    || existing.data.status == QuoteStatus::Converted
                    || !merged_invoices.is_empty()
                    || existing.data.converted_so_id.is_some()
                {
                    QuoteStatus::Converted
                } else {
                    status
                };
                let rec = QuoteEstimateRecord {
                    id: est_id.to_string(),
                    company: ws.company().clone(),
                    customer_id: CustomerId::new(customer_id_str),
                    quote_date: est.date,
                    valid_until: Some(est.valid_until),
                    title,
                    mode,
                    lines,
                    qty_options: if qty_options.is_empty() {
                        existing.data.qty_options
                    } else {
                        qty_options
                    },
                    tax_amount: est.estimated_tax,
                    status: merged_status,
                    converted_invoice_ids: merged_invoices,
                    converted_so_id: existing.data.converted_so_id,
                    approval_token: existing.data.approval_token,
                    approved_at: existing.data.approved_at,
                    notes: existing.data.notes.or(default_notes),
                };
                let _ = MasterStore::update(tx, &rec, existing.version)?;
            }
            None => {
                let rec = QuoteEstimateRecord {
                    id: est_id.to_string(),
                    company: ws.company().clone(),
                    customer_id: CustomerId::new(customer_id_str),
                    quote_date: est.date,
                    valid_until: Some(est.valid_until),
                    title,
                    mode,
                    lines,
                    qty_options,
                    tax_amount: est.estimated_tax,
                    status,
                    converted_invoice_ids,
                    converted_so_id: None,
                    approval_token: None,
                    approved_at: None,
                    notes: default_notes,
                };
                let _ = MasterStore::create(tx, &rec)?;
            }
        }
        Ok(())
    });
}

/// Updates the mirrored [`QuoteEstimateRecord`] in [`MasterStore`] when a Books estimate (or
/// Sales quote) is converted into a customer invoice.
fn sync_estimate_conversion_to_master(ws: &BooksWorkspace, estimate_id: &str, invoice_id: &str) {
    let est_id = estimate_id.trim();
    let inv_id = invoice_id.trim();
    if est_id.is_empty() || inv_id.is_empty() {
        return;
    }
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
    if let Ok(estimates) = list_estimates(ws)
        && let Some(est) = estimates.into_iter().find(|e| e.estimate_id == est_id)
    {
        sync_estimate_to_master(ws, &est);
        return;
    }
    let _ = tenant_db.with_writer_tx(|tx| {
        let _ = MasterStore::init_schema(tx);
        if let Some(mut existing) = MasterStore::get::<QuoteEstimateRecord>(tx, est_id)? {
            existing.data.status = QuoteStatus::Converted;
            if !existing
                .data
                .converted_invoice_ids
                .iter()
                .any(|id| id == inv_id)
            {
                existing.data.converted_invoice_ids.push(inv_id.to_string());
            }
            let _ = MasterStore::update(tx, &existing.data, existing.version)?;
        }
        Ok(())
    });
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
                    if !est.converted_invoice_ids.iter().any(|id| id == inv_id) {
                        est.converted_invoice_ids.push(inv_id.to_string());
                    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    line_details: Vec<InvoiceLineV2>,
    #[serde(default, with = "rust_decimal::serde::str")]
    gross_revenue: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    total_deductions: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_country: Option<String>,
    #[serde(default)]
    marketplace_facilitator: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payment_link_url: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str")]
    deposit_credit_applied: Decimal,
}

/// Posts a customer invoice into canonical `bomcad-finance` AR (`1200`), per-line Revenue
/// (`4000`/`4300`/custom), negative deduction expense accounts (e.g. grain drying/storage/checkoff),
/// and Sales Tax Payable (`2200`). Accepts v1, v2, v3, or v4 requests (`ship_to_*`, 50-state tax
/// auto-calculation, marketplace facilitator flag, deposit credit application, and direct payment
/// link persistence).
pub fn create_customer_invoice(
    ws: &BooksWorkspace,
    req: impl Into<CreateInvoiceV4Request>,
) -> ErpResult<BooksInvoice> {
    create_customer_invoice_v4(ws, req.into())
}

/// Backwards-compatible v3 entry point delegating to [`create_customer_invoice_v4`].
pub fn create_customer_invoice_v3(
    ws: &BooksWorkspace,
    req: CreateInvoiceV3Request,
) -> ErpResult<BooksInvoice> {
    create_customer_invoice_v4(ws, req.into())
}

/// Concrete v4 entry point for JSON/FFI dispatchers supporting `deposit_credit_applied`.
pub fn create_customer_invoice_v4(
    ws: &BooksWorkspace,
    mut req: CreateInvoiceV4Request,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.create")?;
    let inv_id = req.invoice_id.trim().to_string();
    if inv_id.is_empty() {
        return Err(ErpError::Validation("invoice_id must not be empty".into()));
    }
    req.shipment_id = req
        .shipment_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    req.estimate_id = req
        .estimate_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    req.customer_po = req
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // Auto-copy lines (and customer metadata when defaulted) from `estimate_id` when `lines` is empty.
    if req.lines.is_empty()
        && let Some(ref est_id) = req.estimate_id
    {
        let est = list_estimates(ws)?
            .into_iter()
            .find(|e| e.estimate_id == *est_id)
            .ok_or_else(|| ErpError::NotFound(format!("estimate '{est_id}' not found")))?;
        let source_lines: Vec<InvoiceLineV2> = if !est.line_details.is_empty() {
            est.line_details.clone()
        } else {
            est.lines.iter().cloned().map(Into::into).collect()
        };
        if est.mode == EstimateMode::QtyBreaks {
            if let Some(opt_idx) = req.selected_option_index {
                let chosen = source_lines.get(opt_idx).cloned().ok_or_else(|| {
                    ErpError::Validation(format!(
                        "selected_option_index {opt_idx} out of range for qty_breaks estimate '{est_id}' ({} options)",
                        source_lines.len()
                    ))
                })?;
                req.lines = vec![chosen];
            } else if source_lines.len() == 1 {
                req.lines = source_lines;
            } else {
                return Err(ErpError::Validation(format!(
                    "qty_breaks estimate '{est_id}' has {} mutually exclusive options; pass selected_option_index or explicit lines",
                    source_lines.len()
                )));
            }
        } else {
            req.lines = source_lines;
        }
        if req.customer_id == default_customer_id() && !est.customer_id.is_empty() {
            req.customer_id = est.customer_id;
        }
        if req.customer_name == default_customer_name() && !est.customer_name.is_empty() {
            req.customer_name = est.customer_name;
        }
    }

    if req.lines.is_empty() {
        return Err(ErpError::Validation(
            "invoice_id and at least one line are required".into(),
        ));
    }

    let ccy = ws.currency();
    let catalog = load_accounts_catalog(ws)?;
    let header_rev_acct = match req
        .revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => Some(require_active_account(&catalog, c)?.code),
        None => None,
    };

    let mut tax_lines = Vec::with_capacity(req.lines.len());
    let mut dist_lines: Vec<SubledgerDistributionLine> = Vec::new();
    let mut subtotal = Decimal::ZERO;
    let mut gross_revenue = Decimal::ZERO;
    let mut total_deductions = Decimal::ZERO;
    let mut first_rev_acct: Option<AccountCode> = None;

    for (idx, l) in req.lines.iter().enumerate() {
        if l.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "invoice line quantity must be positive".into(),
            ));
        }
        let lt = round_ccy(l.quantity * l.unit_price, ccy);
        let eff_dims = l.dimensions.clone().or_else(|| req.dimensions.clone());

        if lt < Decimal::ZERO {
            let ded_acct_str = l
                .deduction_expense_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice '{}' negative deduction line {} ('{}') requires an explicit deduction_expense_account",
                        inv_id,
                        idx + 1,
                        l.description
                    ))
                })?;
            let ded_acct = require_active_account(&catalog, ded_acct_str)?.code;
            let abs_ded = -lt;
            total_deductions += abs_ded;
            dist_lines.push(SubledgerDistributionLine {
                account: ded_acct,
                is_debit: true,
                amount: abs_ded,
                memo: if l.description.trim().is_empty() {
                    format!("Settlement deduction on invoice {inv_id}")
                } else {
                    l.description.trim().to_string()
                },
                dimensions: eff_dims,
                part_id: if l.part_id.trim().is_empty() {
                    None
                } else {
                    Some(PartId::new(l.part_id.trim()))
                },
                lot_id: None,
            });
        } else if lt > Decimal::ZERO {
            let line_rev_acct = match l
                .revenue_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(c) => require_active_account(&catalog, c)?.code,
                None => match &header_rev_acct {
                    Some(h) => h.clone(),
                    None if l.is_service => crate::accounts::resolve_account_in_catalog(
                        &catalog,
                        AccountRole::Revenue,
                        small_biz_accounts::SERVICE_REVENUE,
                    ),
                    None => crate::accounts::resolve_account_in_catalog(
                        &catalog,
                        AccountRole::Revenue,
                        accounts::PRODUCT_REVENUE,
                    ),
                },
            };
            if first_rev_acct.is_none() {
                first_rev_acct = Some(line_rev_acct.clone());
            }
            gross_revenue += lt;
            dist_lines.push(SubledgerDistributionLine {
                account: line_rev_acct,
                is_debit: false,
                amount: lt,
                memo: if l.description.trim().is_empty() {
                    format!("AR Revenue {inv_id} to {}", req.customer_name.trim())
                } else {
                    l.description.trim().to_string()
                },
                dimensions: eff_dims,
                part_id: if l.part_id.trim().is_empty() {
                    None
                } else {
                    Some(PartId::new(l.part_id.trim()))
                },
                lot_id: None,
            });
        }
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

    let rev_acct = first_rev_acct.or(header_rev_acct).unwrap_or_else(|| {
        if req.lines.iter().all(|l| l.is_service) {
            crate::accounts::resolve_account_in_catalog(
                &catalog,
                AccountRole::Revenue,
                small_biz_accounts::SERVICE_REVENUE,
            )
        } else {
            crate::accounts::resolve_account_in_catalog(
                &catalog,
                AccountRole::Revenue,
                accounts::PRODUCT_REVENUE,
            )
        }
    });

    let ship_to_street = req
        .ship_to_street
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ship_to_city = req
        .ship_to_city
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ship_to_state = req
        .ship_to_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase());
    let ship_to_postal_code = req
        .ship_to_postal_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ship_to_country = req
        .ship_to_country
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase());
    let direct_payment_link_url = match req
        .payment_link_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(url) => {
            if !crate::pdf::is_live_payment_url(url) {
                return Err(ErpError::Validation(
                    "invalid payment_link_url: must be a verified public HTTPS payment checkout URL".into(),
                ));
            }
            Some(url.to_string())
        }
        None => None,
    };

    let (tax_amount, auto_tax_note) = if let Some(explicit_tax) = req.tax_amount {
        (round_ccy(explicit_tax, ccy), None)
    } else if req.marketplace_facilitator {
        (
            Decimal::ZERO,
            Some("Marketplace facilitator collected and remitted sales tax".to_string()),
        )
    } else if req.auto_calculate_tax
        && let Some(ref st) = ship_to_state
        && subtotal > Decimal::ZERO
    {
        let quote = calculate_bounded_us_tax_v2(
            ws,
            BoundedUsTaxV2Request {
                date: req.date,
                ship_to_state: st.clone(),
                ship_to_city: ship_to_city.clone().unwrap_or_default(),
                ship_to_postal_code: ship_to_postal_code.clone().unwrap_or_default(),
                ship_to_country: ship_to_country
                    .clone()
                    .unwrap_or_else(|| "US".to_string()),
                subtotal,
                is_credit_note: false,
                nexus_states: req.nexus_states.clone(),
                exemption_certificate_id: req.exemption_certificate_id.clone(),
                buyer_tax_id: Some(req.customer_id.trim().to_string()),
                custom_rate_table_csv: None,
                item_category: req.item_category,
            },
        )?;
        let note = if let Some(reason) = quote.exempt_or_unsupported_reason {
            format!("{} — {}", quote.jurisdiction, reason)
        } else if quote.tax_total > Decimal::ZERO {
            format!(
                "Destination sales tax ({}, {})",
                quote.jurisdiction, quote.rate_source
            )
        } else {
            format!("No sales tax due ({})", quote.jurisdiction)
        };
        (round_ccy(quote.tax_total, ccy), Some(note))
    } else {
        (Decimal::ZERO, None)
    };
    if tax_amount < Decimal::ZERO {
        return Err(ErpError::Validation("tax_amount cannot be negative".into()));
    }
    let grand_total = subtotal + tax_amount;
    if grand_total <= Decimal::ZERO || subtotal < Decimal::ZERO {
        return Err(ErpError::Validation(
            "invoice net subtotal must be non-negative and grand_total must be positive".into(),
        ));
    }

    let raw_deposit = req.deposit_credit_applied.unwrap_or(Decimal::ZERO);
    if raw_deposit < Decimal::ZERO {
        return Err(ErpError::Validation(
            "deposit_credit_applied cannot be negative".into(),
        ));
    }
    let deposit_credit = round_ccy(raw_deposit, ccy);
    if deposit_credit > grand_total {
        return Err(ErpError::Validation(format!(
            "deposit_credit_applied ({deposit_credit}) cannot exceed invoice grand_total ({grand_total})"
        )));
    }
    let deferred_acct = if deposit_credit > Decimal::ZERO {
        let acct_code = match req
            .deferred_revenue_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => {
                let ac = AccountCode::from(c);
                if catalog.contains_key(&ac) {
                    require_active_account(&catalog, c)?.code
                } else if c == small_biz_accounts::DEFERRED_REVENUE {
                    ac
                } else {
                    require_active_account(&catalog, c)?.code
                }
            }
            None => resolve_account_by_role(
                ws,
                AccountRole::DeferredRevenue,
                small_biz_accounts::DEFERRED_REVENUE,
            )?,
        };
        if !catalog.contains_key(&acct_code) {
            create_account(
                ws,
                CreateAccountV2Request {
                    code: acct_code.as_str().to_string(),
                    name: "Customer Deposits / Deferred Revenue".to_string(),
                    account_type: AccountType::Liability,
                    role: AccountRole::DeferredRevenue,
                    parent_code: None,
                    tax_line_hint: Some(
                        "Balance Sheet Current Liability — Unearned Revenue".to_string(),
                    ),
                    sign_off: req.sign_off.clone(),
                },
            )?;
        }
        Some(acct_code)
    } else {
        None
    };

    let due_date = req
        .due_date
        .unwrap_or_else(|| req.date + chrono::Duration::days(30));
    let tax_note = if req.tax_note.trim().is_empty() {
        if let Some(n) = auto_tax_note {
            n
        } else if tax_amount > Decimal::ZERO {
            "Illustrative invoice tax amount (verify jurisdiction filing separately)".to_string()
        } else {
            "No sales tax charged".to_string()
        }
    } else {
        req.tax_note.trim().to_string()
    };

    let basic_lines: Vec<InvoiceLineInput> = req.lines.iter().map(InvoiceLineV2::to_basic).collect();
    let prior = list_customer_invoices(ws, NaiveDate::MAX)?.invoices;
    if let Some(existing) = prior.iter().find(|i| i.invoice_id == inv_id) {
        if existing.date == req.date
            && existing.due_date == due_date
            && existing.customer_id == req.customer_id.trim()
            && existing.customer_name == req.customer_name.trim()
            && existing.shipment_id == req.shipment_id
            && existing.estimate_id == req.estimate_id
            && existing.revenue_account == rev_acct
            && existing.lines == basic_lines
            && existing.tax_amount == tax_amount
            && existing.tax_note == tax_note
            && existing.customer_po == req.customer_po
            && existing.deposit_credit_applied == deposit_credit
        {
            if let Some(ref est_id) = existing.estimate_id {
                sync_estimate_conversion_to_master(ws, est_id, &existing.invoice_id);
            }
            return Ok(existing.clone());
        }
        return Err(ErpError::Validation(format!(
            "invoice '{inv_id}' already exists with different billing details"
        )));
    }
    if let Some(id) = req.shipment_id.as_deref() {
        let delivery = list_shipments(ws)?
            .into_iter()
            .find(|s| s.shipment_id == id)
            .ok_or_else(|| ErpError::NotFound(format!("shipment '{id}' not found")))?;
        let mut quantity = Decimal::ZERO;
        for line in req
            .lines
            .iter()
            .filter(|line| !line.is_service && line.unit_price >= Decimal::ZERO)
        {
            let part = delivery.finished_part.as_str();
            if !line.part_id.trim().is_empty() && line.part_id.trim() != part {
                return Err(ErpError::Validation(format!(
                    "shipment '{id}' contains '{part}', not '{}'",
                    line.part_id
                )));
            }
            quantity += line.quantity;
        }
        let billed: Decimal = prior
            .iter()
            .filter(|invoice| invoice.shipment_id.as_deref() == Some(id))
            .flat_map(|invoice| &invoice.lines)
            .filter(|line| !line.is_service && line.unit_price >= Decimal::ZERO)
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
        invoice_id: inv_id.clone(),
        company: ws.company().clone(),
        series: "INV".to_string(),
        folio: inv_id.clone(),
        kind: InvoiceKind::Standard,
        issue_datetime: date_to_utc(req.date),
        due_date,
        currency: ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: company_party_info(ws),
        buyer: PartyTaxInfo {
            legal_name: req.customer_name.trim().to_string(),
            tax_id: req.customer_id.trim().to_string(),
            country_iso2: ship_to_country
                .clone()
                .unwrap_or_else(|| "US".to_string()),
            postal_code: ship_to_postal_code.clone().unwrap_or_default(),
            state: ship_to_state.clone().unwrap_or_default(),
            city: ship_to_city.clone().unwrap_or_default(),
            street: ship_to_street.clone().unwrap_or_default(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: req.exemption_certificate_id.clone(),
        },
        payment_terms: "Net 30".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "card_or_transfer".to_string(),
        buyer_reference: req.customer_po.clone().or_else(|| req.shipment_id.clone()),
        export_code: None,
        lines: tax_lines,
        subtotal,
        tax_total: tax_amount,
        withholding_total: Decimal::ZERO,
        grand_total,
        reference_po: req.customer_po.clone(),
        reference_so: req.shipment_id.clone(),
        wbs_id: None,
        partner_company: None,
    };

    let engine = build_finance_engine(ws)?;
    let (posted, mut batch) = if dist_lines.is_empty() {
        engine.prepare_ar_invoice(ws.store(), &actor, &tax_inv, ccy, Some(rev_acct.clone()))?
    } else {
        engine.prepare_ar_invoice_with_lines(ws.store(), &actor, &tax_inv, ccy, dist_lines)?
    };

    let meta = InvoiceMetaPayload {
        invoice_id: inv_id.clone(),
        date: req.date,
        due_date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: req.shipment_id.clone(),
        estimate_id: req.estimate_id.clone(),
        revenue_account: rev_acct.clone(),
        lines: basic_lines.clone(),
        subtotal,
        tax_amount,
        tax_note: tax_note.clone(),
        grand_total,
        journal_entry_id: posted.journal.entry.id.clone(),
        customer_po: req.customer_po.clone(),
        line_details: req.lines.clone(),
        gross_revenue,
        total_deductions,
        ship_to_street: ship_to_street.clone(),
        ship_to_city: ship_to_city.clone(),
        ship_to_state: ship_to_state.clone(),
        ship_to_postal_code: ship_to_postal_code.clone(),
        ship_to_country: ship_to_country.clone(),
        marketplace_facilitator: req.marketplace_facilitator,
        payment_link_url: direct_payment_link_url.clone(),
        deposit_credit_applied: deposit_credit,
    };
    batch.push(
        EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_invoice",
            &inv_id,
            "books.invoice_recorded",
            serde_json::to_value(&meta)?,
        )
        .with_occurred_at(date_to_utc(req.date)),
    );
    let net_open_after_deposit = round_ccy(grand_total - deposit_credit, ccy);
    if let Some(ref checkout_url) = direct_payment_link_url
        && net_open_after_deposit > Decimal::ZERO
    {
        let link_id = format!("plink_{inv_id}");
        let link_rec = PaymentLinkRecord {
            link_id: link_id.clone(),
            invoice_id: inv_id.clone(),
            mode: "live_provider".to_string(),
            checkout_url: checkout_url.clone(),
            amount: net_open_after_deposit,
            currency: ccy.to_string(),
            notice: "Verified live payment processor checkout URL attached on invoice creation."
                .to_string(),
        };
        batch.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_payment_link",
                &link_id,
                "books.payment_link_created",
                serde_json::to_value(&link_rec)?,
            )
            .with_occurred_at(date_to_utc(req.date)),
        );
    }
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
            ("books_invoice", inv_id.as_str(), 0),
            ("journal", &posted.journal.entry.id, 0),
        ],
        &batch,
    )?;

    if let Some(ref def_acct) = deferred_acct
        && deposit_credit > Decimal::ZERO
    {
        engine.post_ar_receipt(
            ws.store(),
            &actor,
            &ArReceiptRequest {
                receipt_id: format!("INVDEP-{inv_id}"),
                company: ws.company().clone(),
                invoice_id: inv_id.clone(),
                receipt_date: req.date,
                amount: deposit_credit,
                currency: ccy,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: Some(def_acct.clone()),
                reference: format!("Customer deposit credit applied to invoice {inv_id}"),
            },
        )?;
    }

    if let Some(ref est_id) = req.estimate_id {
        sync_estimate_conversion_to_master(ws, est_id, &inv_id);
    }

    let initial_status = if net_open_after_deposit.is_zero() {
        "paid"
    } else if deposit_credit > Decimal::ZERO {
        "partial"
    } else {
        "open"
    };

    Ok(BooksInvoice {
        invoice_id: inv_id,
        date: req.date,
        due_date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: req.shipment_id,
        estimate_id: req.estimate_id,
        revenue_account: rev_acct,
        lines: basic_lines,
        subtotal,
        tax_amount,
        tax_note,
        grand_total,
        open_amount: net_open_after_deposit,
        status: initial_status.to_string(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: posted.journal.entry.id,
        payment_link_url: if net_open_after_deposit > Decimal::ZERO {
            direct_payment_link_url
        } else {
            None
        },
        customer_po: req.customer_po,
        line_details: req.lines,
        gross_revenue,
        total_deductions,
        ship_to_street,
        ship_to_city,
        ship_to_state,
        ship_to_postal_code,
        ship_to_country,
        marketplace_facilitator: req.marketplace_facilitator,
        amount_paid: deposit_credit,
        deposit_credit_applied: deposit_credit,
    })
}

/// Attaches a verified live payment processor checkout URL to an open customer invoice.
///
/// Fails closed with `INTEGRATION_NOT_CONFIGURED` when no verified external `provider_checkout_url`
/// is supplied, and strictly rejects non-HTTPS or local/sandbox placeholder URLs.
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
    let checkout_url = req
        .provider_checkout_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ErpError::Validation(
                "INTEGRATION_NOT_CONFIGURED: configure Stripe or Square via /api/v2/tenants/{tenant}/integrations/payments/link".into(),
            )
        })?;
    if !crate::pdf::is_live_payment_url(checkout_url) {
        return Err(ErpError::Validation(
            "invalid provider_checkout_url: must be a verified public HTTPS payment checkout URL (local/sandbox placeholder URLs are rejected)".into(),
        ));
    }
    let provider_mode = req
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("live_provider")
        .to_string();
    let link_id = format!("plink_{}", inv.invoice_id);
    let rec = PaymentLinkRecord {
        link_id: link_id.clone(),
        invoice_id: inv.invoice_id.clone(),
        mode: provider_mode,
        checkout_url: checkout_url.to_string(),
        amount: amt,
        currency: ws.currency().to_string(),
        notice: "Verified live payment processor checkout URL attached to invoice.".to_string(),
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

/// Records full or partial customer payment against an invoice into Checking (`1100`),
/// Undeposited Funds (`1120`), or Processor Clearing (`1150`) via canonical
/// `FinanceEngine::post_ar_receipt`, with optional `tip_amount` credited to `2250` Crew Tips
/// Payable or `4350` Tips Revenue. Idempotent by `payment_id`.
pub fn record_customer_payment(
    ws: &BooksWorkspace,
    req: impl Into<RecordCustomerPaymentV2Request>,
) -> ErpResult<SubledgerSettlementPosting> {
    let req = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payments.collect")?;
    let pay_id = req.payment_id.trim();
    if pay_id.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let catalog = load_accounts_catalog(ws)?;
    let dest_acct = require_active_account(&catalog, &req.deposit_account)?;
    let ccy = ws.currency();
    let je_id = format!("AR-REC-{pay_id}");
    let req_amt = round_ccy(req.amount, ccy);
    let tip_amt = round_ccy(req.tip_amount.unwrap_or(Decimal::ZERO), ccy);
    if tip_amt < Decimal::ZERO {
        return Err(ErpError::Validation("tip_amount cannot be negative".into()));
    }
    let tip_acct = if tip_amt > Decimal::ZERO {
        let code = req
            .tip_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(accounts::CREW_TIPS_PAYABLE);
        Some(require_active_account(&catalog, code)?.code)
    } else {
        None
    };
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
        invoice_id: inv_id_trim.to_string(),
        receipt_date: req.date,
        amount: req_amt,
        currency: ccy,
        fx_rate_to_functional: Decimal::ONE,
        cash_account: Some(dest_acct.code.clone()),
        reference: if req.reference.trim().is_empty() {
            pay_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
    };
    let settled = engine.post_ar_receipt(ws.store(), &actor, &ar_req)?;

    if let Some(t_acct) = tip_acct
        && tip_amt > Decimal::ZERO
    {
        let tip_je_id = format!("AR-TIP-{pay_id}");
        if find_existing_journal(ws, &tip_je_id)?.is_none() {
            let tip_je = JournalEntry {
                id: tip_je_id,
                company: ws.company().clone(),
                posting_date: req.date,
                document_date: req.date,
                period: FiscalPeriod::from_date(req.date),
                reference: format!("TIP:{pay_id}"),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        dest_acct.code,
                        tip_amt,
                        ccy,
                        format!("Customer tip collected on payment {pay_id}"),
                    ),
                    JournalLine::credit(
                        t_acct,
                        tip_amt,
                        ccy,
                        format!("Customer tip allocation for invoice {inv_id_trim}"),
                    ),
                ],
                posted_by: actor.id.clone(),
            };
            engine.post_journal(ws.store(), &actor, tip_je)?;
        }
    }

    Ok(settled)
}

/// Records a customer credit memo debiting the originating line's `revenue_account` (never
/// hardcoded `4000`), optionally applying to an open invoice OR issuing a direct cash refund
/// (`Dr 1200 / Cr cash_account`), optionally restocking returned RMA units into `1320` FG or
/// `1340` Quarantine, and supporting `$0.00` warranty exchange RMAs (`is_warranty_exchange: true`
/// with `grand == 0`, quarantining defective units in `1340` and/or shipping replacements from
/// `1320` FG to `5620 Warranty & RMA Expense`).
pub fn record_customer_credit(
    ws: &BooksWorkspace,
    req: impl Into<RecordCustomerCreditV3Request>,
) -> ErpResult<BooksInvoice> {
    record_customer_credit_v3(ws, req.into())
}

/// Concrete v3 entry point for JSON/FFI dispatchers.
pub fn record_customer_credit_v3(
    ws: &BooksWorkspace,
    req: RecordCustomerCreditV3Request,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.credit")?;
    let credit_id = req.credit_id.trim();
    let ccy = ws.currency();
    let sub = round_ccy(req.amount, ccy);
    let tax = round_ccy(req.tax_amount.unwrap_or(Decimal::ZERO), ccy);
    let grand = sub + tax;
    let is_zero_dollar_rma = grand == Decimal::ZERO
        && (req.is_warranty_exchange || req.rma_restock.is_some() || req.replacement_part_id.is_some());
    if credit_id.is_empty() || (grand <= Decimal::ZERO && !is_zero_dollar_rma) {
        return Err(ErpError::Validation(
            "credit_id and positive amount are required (or is_warranty_exchange / rma_restock for $0.00 warranty RMA)".into(),
        ));
    }
    if is_zero_dollar_rma && req.rma_restock.is_none() && req.replacement_part_id.is_none() {
        return Err(ErpError::Validation(
            "$0.00 warranty RMA exchange requires rma_restock and/or replacement_part_id".into(),
        ));
    }

    let mut catalog = load_accounts_catalog(ws)?;
    let target_inv_record = if let Some(ref target_id) = req.apply_to_invoice_id {
        list_customer_invoices(ws, NaiveDate::MAX)?
            .invoices
            .into_iter()
            .find(|i| i.invoice_id == target_id.trim())
    } else {
        None
    };

    // Resolve originating revenue account(s) — NEVER silently hardcode 4000!
    let resolved_rev_acct = match req
        .revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => require_active_account(&catalog, c)?.code,
        None => target_inv_record
            .as_ref()
            .map(|inv| inv.revenue_account.clone())
            .unwrap_or_else(|| AccountCode::from(accounts::PRODUCT_REVENUE)),
    };

    // Ensure 5620 Warranty & RMA Expense exists when handling a warranty exchange.
    let warranty_acct = if req.is_warranty_exchange || req.scrap_returned_unit || req.replacement_part_id.is_some() {
        let code = match req
            .warranty_expense_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => require_active_account(&catalog, c)?.code,
            None => resolve_account_by_role(
                ws,
                AccountRole::WarrantyRma,
                small_biz_accounts::WARRANTY_RMA_EXPENSE,
            )?,
        };
        if !catalog.contains_key(&code) {
            create_account(
                ws,
                CreateAccountV2Request {
                    code: code.as_str().to_string(),
                    name: "Warranty & RMA Expense".to_string(),
                    account_type: AccountType::Expense,
                    role: AccountRole::WarrantyRma,
                    parent_code: None,
                    tax_line_hint: Some("Schedule C / Form 1120 Warranty & RMA Expense".to_string()),
                    sign_off: req.sign_off.clone(),
                },
            )?;
            catalog = load_accounts_catalog(ws)?;
        }
        Some(code)
    } else {
        None
    };

    let desc = if req.description.trim().is_empty() {
        if is_zero_dollar_rma {
            format!("Warranty RMA exchange {credit_id}")
        } else {
            format!("Customer credit {credit_id}")
        }
    } else {
        req.description.trim().to_string()
    };

    let engine = build_finance_engine(ws)?;
    let mut primary_je_id = String::new();
    let mut settled_via_refund_or_apply = is_zero_dollar_rma;

    if grand > Decimal::ZERO {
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

        let multi_rev_dist: Option<Vec<SubledgerDistributionLine>> = if req.revenue_account.is_none()
            && let Some(ref orig_inv) = target_inv_record
            && !orig_inv.line_details.is_empty()
        {
            let mut by_acct: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            for l in &orig_inv.line_details {
                let lt = round_ccy(l.quantity * l.unit_price, ccy);
                if lt > Decimal::ZERO {
                    let code = match l.revenue_account.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(c) => AccountCode::from(c),
                        None if l.is_service => AccountCode::from(small_biz_accounts::SERVICE_REVENUE),
                        None => orig_inv.revenue_account.clone(),
                    };
                    *by_acct.entry(code).or_insert(Decimal::ZERO) += lt;
                }
            }
            if by_acct.len() > 1 {
                let total_rev: Decimal = by_acct.values().copied().sum();
                if total_rev > Decimal::ZERO {
                    let entries: Vec<(AccountCode, Decimal)> = by_acct.into_iter().collect();
                    let mut used = Decimal::ZERO;
                    let last = entries.len() - 1;
                    let mut dist = Vec::with_capacity(entries.len());
                    for (idx, (acct, orig_amt)) in entries.into_iter().enumerate() {
                        let share = if idx == last {
                            sub - used
                        } else {
                            round_ccy(sub * orig_amt / total_rev, ccy)
                        };
                        used += share;
                        if share > Decimal::ZERO {
                            dist.push(SubledgerDistributionLine {
                                account: acct,
                                is_debit: false, // flipped automatically to debit by CreditNote kind
                                amount: share,
                                memo: desc.clone(),
                                dimensions: None,
                                part_id: None,
                                lot_id: None,
                            });
                        }
                    }
                    if !dist.is_empty() { Some(dist) } else { None }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let posted = if let Some(dist) = multi_rev_dist {
            engine.post_ar_invoice_with_lines(ws.store(), &actor, &credit_inv, ccy, dist)?
        } else {
            engine.post_ar_invoice(
                ws.store(),
                &actor,
                &credit_inv,
                ccy,
                Some(resolved_rev_acct.clone()),
            )?
        };
        primary_je_id = posted.journal.entry.id;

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
            settled_via_refund_or_apply = true;
        } else if let Some(ref refund_acct_str) = req
            .refund_from_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let refund_acct = require_active_account(&catalog, refund_acct_str)?.code;
            engine.post_ar_credit_refund(
                ws.store(),
                &actor,
                &ArCreditRefundRequest {
                    refund_id: format!("REF-{credit_id}"),
                    company: ws.company().clone(),
                    credit_note_id: credit_id.to_string(),
                    refund_date: req.date,
                    amount: grand,
                    currency: ccy,
                    cash_account: Some(refund_acct),
                    reference: format!("Cash refund for {credit_id}"),
                },
            )?;
            settled_via_refund_or_apply = true;
        }
    }

    // Optional RMA inventory restock (`1320` FG or `1340` Quarantine) with exact FIFO COGS / Warranty offset.
    if let Some(ref rma) = req.rma_restock {
        let part_str = rma.part_id.trim();
        if part_str.is_empty() || rma.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "rma_restock requires non-empty part_id and positive quantity".into(),
            ));
        }
        let part_id = PartId::new(part_str);
        let dest_lower = rma.destination.trim().to_ascii_lowercase();
        let bucket = match dest_lower.as_str() {
            "quarantine" | "1340" | "qa" | "qa_hold" | "scrap" => StockBucket::Quarantine,
            "fg" | "1320" | "unrestricted" if !req.is_warranty_exchange => StockBucket::Unrestricted,
            "" if req.is_warranty_exchange => StockBucket::Quarantine,
            _ if req.is_warranty_exchange && dest_lower == "fg" => StockBucket::Unrestricted,
            _ => StockBucket::Unrestricted,
        };
        let inv_acct = bucket.inventory_account(InventoryClass::FinishedGoods);

        // Determine exact FIFO COGS unit cost from explicit override, shipment, or historical 601 event.
        let ship_id_opt = rma
            .shipment_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| target_inv_record.as_ref().and_then(|inv| inv.shipment_id.clone()));

        let unit_cost = if let Some(uc) = rma.unit_cost {
            UnitCost::new(uc, ccy).amount()
        } else if let Some(ref sid) = ship_id_opt
            && let Some(ship) = list_shipments(ws)?
                .into_iter()
                .find(|s| s.shipment_id == *sid)
            && ship.units_shipped > Decimal::ZERO
        {
            UnitCost::from_total_and_qty(ship.total_cogs, ship.units_shipped, ccy)?.amount()
        } else {
            // Fall back to latest SalesDelivery (601) stock event for this part.
            let stock_events = ws.store().query(&EventFilter {
                company: Some(ws.company().clone()),
                aggregate_type: Some("stock".to_string()),
                ..Default::default()
            })?;
            let found_uc = stock_events
                .into_iter()
                .rev()
                .filter_map(|ev| serde_json::from_value::<StockEventPayload>(ev.payload).ok())
                .find(|p| {
                    p.movement_type == MovementType::SalesDelivery
                        && p.part_id == part_id
                        && p.base_qty > Decimal::ZERO
                })
                .and_then(|p| UnitCost::from_total_and_qty(p.total_value, p.base_qty, ccy).ok())
                .map(|u| u.amount());
            found_uc.ok_or_else(|| {
                ErpError::Validation(format!(
                    "rma_restock for '{}' requires unit_cost or a prior shipment to determine exact FIFO COGS",
                    part_str
                ))
            })?
        };

        let restock_val = round_ccy(rma.quantity * unit_cost, ccy);
        if restock_val > Decimal::ZERO {
            let rma_je_id = format!("RMA-{credit_id}");
            if find_existing_journal(ws, &rma_je_id)?.is_none() {
                let dest_key = StockKey::new(
                    ws.company().clone(),
                    PlantId::new(DEFAULT_PLANT),
                    StorageLocation::new(DEFAULT_STORAGE_LOCATION),
                    part_id.clone(),
                    bucket.clone(),
                    rma.lot_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(LotId::new),
                    rma.serial_no
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(SerialNo::new),
                );
                let occurred = date_to_utc(req.date);
                let stock_ev_id = bomcad_erp_core::EventId::now();
                let layer_id = format!("RMA:{credit_id}:{stock_ev_id}");
                let layer_delta = LayerDelta {
                    stock_key: dest_key.clone(),
                    layer_id: layer_id.clone(),
                    received_at: occurred,
                    source_event_id: stock_ev_id,
                    unit_cost,
                    qty_delta: rma.quantity,
                    value_delta: restock_val,
                    currency: ccy,
                    base_unit: Unit::Ea,
                    inventory_class: InventoryClass::FinishedGoods,
                    valuation_method: ValuationMethod::Fifo,
                };
                let stock_payload = StockEventPayload {
                    movement_type: MovementType::CycleCountAdjustment,
                    sap_code: "651".to_string(),
                    part_id: part_id.clone(),
                    posting_date: req.date,
                    reference: format!("RMA:{credit_id}"),
                    base_unit: Unit::Ea,
                    base_qty: rma.quantity,
                    tx_qty: Qty::new(rma.quantity, Unit::Ea),
                    currency: ccy,
                    valuation_method: ValuationMethod::Fifo,
                    inventory_class: InventoryClass::FinishedGoods,
                    total_value: restock_val,
                    variance_account: None,
                    variance_amount: None,
                    source_key: None,
                    dest_key: Some(dest_key.clone()),
                    lot_id: dest_key.lot_id.clone(),
                    serial_no: dest_key.serial_no.clone(),
                    order_id: None,
                    wbs_id: None,
                    partner_company: None,
                    wip_delta: Decimal::ZERO,
                    layer_deltas: vec![layer_delta],
                    reservation_deltas: Vec::new(),
                    reason: Some(format!("Customer RMA restock for {credit_id}")),
                    journal_event_id: None,
                    paired_event_id: None,
                };
                let mut stock_ev = EventEnvelope::new(
                    ws.company().clone(),
                    Some(PlantId::new(DEFAULT_PLANT)),
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "stock",
                    format!("RMA-{credit_id}"),
                    "stock.rma_restocked",
                    serde_json::Value::Null,
                )
                .with_occurred_at(occurred);
                stock_ev.id = stock_ev_id;

                let credit_acct = if req.is_warranty_exchange {
                    warranty_acct
                        .clone()
                        .unwrap_or_else(|| AccountCode::from(small_biz_accounts::WARRANTY_RMA_EXPENSE))
                } else {
                    AccountCode::from(accounts::COGS)
                };
                let rma_je = JournalEntry {
                    id: rma_je_id.clone(),
                    company: ws.company().clone(),
                    posting_date: req.date,
                    document_date: req.date,
                    period: FiscalPeriod::from_date(req.date),
                    reference: format!("RMA:{credit_id}"),
                    source_event_id: Some(stock_ev_id),
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            inv_acct.clone(),
                            restock_val,
                            ccy,
                            format!("RMA 651 restock ({}) for {credit_id}", part_id.as_str()),
                        )
                        .with_part(Some(part_id.clone()), dest_key.lot_id.clone()),
                        JournalLine::credit(
                            credit_acct,
                            restock_val,
                            ccy,
                            format!("RMA 651 FIFO offset for {credit_id}"),
                        )
                        .with_part(Some(part_id.clone()), dest_key.lot_id.clone()),
                    ],
                    posted_by: actor.id.clone(),
                };
                let (_posted_rma, rma_je_ev) = engine.prepare_journal(ws.store(), &actor, rma_je)?;
                let mut stock_payload = stock_payload;
                stock_payload.journal_event_id = Some(rma_je_ev.id);
                stock_ev.payload = serde_json::to_value(&stock_payload)?;
                let mut rma_events = vec![stock_ev, rma_je_ev];

                if req.scrap_returned_unit || dest_lower == "scrap" {
                    let scrap_ev_id = bomcad_erp_core::EventId::now();
                    let scrap_layer = LayerDelta {
                        stock_key: dest_key.clone(),
                        layer_id,
                        received_at: occurred,
                        source_event_id: scrap_ev_id,
                        unit_cost,
                        qty_delta: -rma.quantity,
                        value_delta: -restock_val,
                        currency: ccy,
                        base_unit: Unit::Ea,
                        inventory_class: InventoryClass::FinishedGoods,
                        valuation_method: ValuationMethod::Fifo,
                    };
                    let mut scrap_payload = StockEventPayload {
                        movement_type: MovementType::Scrap,
                        sap_code: "551".to_string(),
                        part_id: part_id.clone(),
                        posting_date: req.date,
                        reference: format!("RMA-SCRAP:{credit_id}"),
                        base_unit: Unit::Ea,
                        base_qty: rma.quantity,
                        tx_qty: Qty::new(rma.quantity, Unit::Ea),
                        currency: ccy,
                        valuation_method: ValuationMethod::Fifo,
                        inventory_class: InventoryClass::FinishedGoods,
                        total_value: restock_val,
                        variance_account: None,
                        variance_amount: None,
                        source_key: Some(dest_key.clone()),
                        dest_key: None,
                        lot_id: dest_key.lot_id.clone(),
                        serial_no: dest_key.serial_no.clone(),
                        order_id: None,
                        wbs_id: None,
                        partner_company: None,
                        wip_delta: Decimal::ZERO,
                        layer_deltas: vec![scrap_layer],
                        reservation_deltas: Vec::new(),
                        reason: Some(format!("Warranty RMA defective unit write-off ({credit_id})")),
                        journal_event_id: None,
                        paired_event_id: None,
                    };
                    let mut scrap_ev = EventEnvelope::new(
                        ws.company().clone(),
                        Some(PlantId::new(DEFAULT_PLANT)),
                        &actor.id,
                        BOOKS_WRITER_ID,
                        "stock",
                        format!("RMA-SCRAP-{credit_id}"),
                        "stock.rma_scrapped",
                        serde_json::Value::Null,
                    )
                    .with_occurred_at(occurred);
                    scrap_ev.id = scrap_ev_id;

                    let w_acct = warranty_acct
                        .clone()
                        .unwrap_or_else(|| AccountCode::from(small_biz_accounts::WARRANTY_RMA_EXPENSE));
                    let scrap_je = JournalEntry {
                        id: format!("RMA-SCRAP-{credit_id}"),
                        company: ws.company().clone(),
                        posting_date: req.date,
                        document_date: req.date,
                        period: FiscalPeriod::from_date(req.date),
                        reference: format!("RMA-SCRAP:{credit_id}"),
                        source_event_id: Some(scrap_ev_id),
                        reverses_entry_id: None,
                        lines: vec![
                            JournalLine::debit(
                                w_acct,
                                restock_val,
                                ccy,
                                format!("Warranty RMA scrap write-off ({}) for {credit_id}", part_id.as_str()),
                            )
                            .with_part(Some(part_id.clone()), dest_key.lot_id.clone()),
                            JournalLine::credit(
                                inv_acct,
                                restock_val,
                                ccy,
                                format!("Relieve quarantined RMA unit for {credit_id}"),
                            )
                            .with_part(Some(part_id), dest_key.lot_id),
                        ],
                        posted_by: actor.id.clone(),
                    };
                    let (_posted_scrap, scrap_je_ev) =
                        engine.prepare_journal(ws.store(), &actor, scrap_je)?;
                    scrap_payload.journal_event_id = Some(scrap_je_ev.id);
                    scrap_ev.payload = serde_json::to_value(&scrap_payload)?;
                    rma_events.push(scrap_ev);
                    rma_events.push(scrap_je_ev);
                }

                ws.store().append(&rma_events)?;
            }
            if primary_je_id.is_empty() {
                primary_je_id = rma_je_id;
            }
        }
    }

    // Optional $0 warranty replacement shipment from 1320 FG -> 5620 Warranty & RMA Expense.
    if let Some(ref repl_part_raw) = req
        .replacement_part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let repl_qty = req.replacement_quantity.unwrap_or(Decimal::ONE);
        if repl_qty <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "replacement_quantity must be positive".into(),
            ));
        }
        let repl_je_id = format!("RMA-REPL-{credit_id}");
        if find_existing_journal(ws, &repl_je_id)?.is_none() {
            let repl_part = PartId::new(*repl_part_raw);
            let policy = LedgerPolicy::new(ccy)
                .with_writer(BOOKS_WRITER_ID)
                .with_part(PartValuationConfig::new(
                    repl_part.clone(),
                    Unit::Ea,
                    ValuationMethod::Fifo,
                    InventoryClass::FinishedGoods,
                    ccy,
                ));
            let mut deliv = MovementRequest::sales_delivery(
                ws.company().clone(),
                PlantId::new(DEFAULT_PLANT),
                StorageLocation::new(DEFAULT_STORAGE_LOCATION),
                repl_part.clone(),
                Qty::new(repl_qty, Unit::Ea),
                req.date,
                format!("RMA-REPL:{credit_id}"),
            );
            deliv.lot_id = req
                .replacement_lot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(LotId::new);
            deliv.serial_no = req
                .replacement_serial_no
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(SerialNo::new);
            let res = LedgerService::post_movement(ws.store(), &actor, &policy, deliv)?;
            let repl_cost = round_ccy(res.total_value.amount, ccy);
            if repl_cost > Decimal::ZERO {
                let w_acct = warranty_acct
                    .clone()
                    .unwrap_or_else(|| AccountCode::from(small_biz_accounts::WARRANTY_RMA_EXPENSE));
                let reclass = JournalEntry {
                    id: repl_je_id.clone(),
                    company: ws.company().clone(),
                    posting_date: req.date,
                    document_date: req.date,
                    period: FiscalPeriod::from_date(req.date),
                    reference: format!("RMA-REPL:{credit_id}"),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            w_acct,
                            repl_cost,
                            ccy,
                            format!(
                                "Warranty replacement shipment ({}) for {credit_id}",
                                repl_part.as_str()
                            ),
                        )
                        .with_part(Some(repl_part.clone()), None),
                        JournalLine::credit(
                            accounts::COGS,
                            repl_cost,
                            ccy,
                            format!("Reclassify warranty replacement COGS for {credit_id}"),
                        )
                        .with_part(Some(repl_part), None),
                    ],
                    posted_by: actor.id.clone(),
                };
                engine.post_journal(ws.store(), &actor, reclass)?;
            }
        }
        if primary_je_id.is_empty() {
            primary_je_id = repl_je_id;
        }
    }

    Ok(BooksInvoice {
        invoice_id: credit_id.to_string(),
        date: req.date,
        due_date: req.date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: req.customer_name.trim().to_string(),
        shipment_id: None,
        estimate_id: None,
        revenue_account: resolved_rev_acct,
        lines: vec![],
        subtotal: -sub,
        tax_amount: -tax,
        tax_note: if is_zero_dollar_rma {
            "Warranty RMA exchange ($0.00)".to_string()
        } else {
            "Customer credit memo".to_string()
        },
        grand_total: -grand,
        open_amount: if settled_via_refund_or_apply {
            Decimal::ZERO
        } else {
            -grand
        },
        status: if is_zero_dollar_rma {
            "warranty_exchange".to_string()
        } else if req.apply_to_invoice_id.is_some() {
            "applied".to_string()
        } else if req.refund_from_account.is_some() {
            "refunded".to_string()
        } else {
            "credit_open".to_string()
        },
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: primary_je_id,
        payment_link_url: None,
        customer_po: None,
        line_details: Vec::new(),
        gross_revenue: -sub,
        total_deductions: Decimal::ZERO,
        ship_to_street: None,
        ship_to_city: None,
        ship_to_state: None,
        ship_to_postal_code: None,
        ship_to_country: None,
        marketplace_facilitator: false,
        amount_paid: Decimal::ZERO,
        deposit_credit_applied: Decimal::ZERO,
    })
}

/// Dedicated `$0.00` warranty RMA exchange entry point (`books.rma.warranty_exchange`).
pub fn record_warranty_rma_exchange(
    ws: &BooksWorkspace,
    mut req: WarrantyRmaExchangeRequest,
) -> ErpResult<BooksInvoice> {
    if let Some(ref mut rma) = req.rma_restock
        && rma.destination.trim().is_empty()
    {
        rma.destination = "quarantine".to_string();
    }
    record_customer_credit_v3(
        ws,
        RecordCustomerCreditV3Request {
            credit_id: req.rma_id,
            date: req.date,
            customer_id: req.customer_id,
            customer_name: req.customer_name,
            amount: Decimal::ZERO,
            tax_amount: Some(Decimal::ZERO),
            description: req.description,
            apply_to_invoice_id: req.original_invoice_id,
            revenue_account: None,
            rma_restock: req.rma_restock,
            refund_from_account: None,
            is_warranty_exchange: true,
            scrap_returned_unit: req.scrap_returned_unit,
            replacement_part_id: req.replacement_part_id,
            replacement_quantity: req.replacement_quantity,
            replacement_lot_id: req.replacement_lot_id,
            replacement_serial_no: req.replacement_serial_no,
            warranty_expense_account: req.warranty_expense_account,
            sign_off: req.sign_off,
        },
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomerDepositMetaPayload {
    deposit_id: String,
    date: NaiveDate,
    customer_id: String,
    customer_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    original_amount: Decimal,
    deposit_account: AccountCode,
    deferred_revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_revenue_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference_order_id: Option<String>,
    description: String,
    journal_entry_id: String,
}

/// Records an unearned customer deposit / pre-order / seasonal retainer (`Dr 1100|1150 / Cr 2400`).
/// Idempotent by `deposit_id`.
pub fn record_customer_deposit(
    ws: &BooksWorkspace,
    req: RecordCustomerDepositRequest,
) -> ErpResult<CustomerDepositRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.deposits.record")?;
    let dep_id = req.deposit_id.trim();
    if dep_id.is_empty() {
        return Err(ErpError::Validation("deposit_id must not be empty".into()));
    }
    let ccy = ws.currency();
    let amt = round_ccy(req.amount, ccy);
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation("deposit amount must be positive".into()));
    }

    if let Some(existing) = list_customer_deposits(ws)?
        .into_iter()
        .find(|d| d.deposit_id == dep_id)
    {
        if existing.original_amount == amt
            && existing.date == req.date
            && existing.customer_id == req.customer_id.trim()
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "deposit_id '{dep_id}' already exists with different details"
        )));
    }

    let mut catalog = load_accounts_catalog(ws)?;
    let cash_acct = require_active_account(&catalog, &req.deposit_account)?.code;
    let deferred_acct = match req
        .deferred_revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => {
            let ac = AccountCode::from(c);
            if catalog.contains_key(&ac) {
                require_active_account(&catalog, c)?.code
            } else if c == small_biz_accounts::DEFERRED_REVENUE {
                ac
            } else {
                require_active_account(&catalog, c)?.code
            }
        }
        None => resolve_account_by_role(
            ws,
            AccountRole::DeferredRevenue,
            small_biz_accounts::DEFERRED_REVENUE,
        )?,
    };
    if !catalog.contains_key(&deferred_acct) {
        create_account(
            ws,
            CreateAccountV2Request {
                code: deferred_acct.as_str().to_string(),
                name: "Customer Deposits / Deferred Revenue".to_string(),
                account_type: AccountType::Liability,
                role: AccountRole::DeferredRevenue,
                parent_code: None,
                tax_line_hint: Some("Balance Sheet Current Liability — Unearned Revenue".to_string()),
                sign_off: req.sign_off.clone(),
            },
        )?;
        catalog = load_accounts_catalog(ws)?;
    }
    let target_rev = match req
        .target_revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => Some(require_active_account(&catalog, c)?.code),
        None => None,
    };

    let customer_name_clean = if req.customer_name.trim().is_empty() {
        req.customer_id.trim().to_string()
    } else {
        req.customer_name.trim().to_string()
    };
    let desc = if req.description.trim().is_empty() {
        format!("Customer deposit {dep_id} — {customer_name_clean}")
    } else {
        req.description.trim().to_string()
    };
    let je_id = format!("DEP-{dep_id}");
    let mut dr = JournalLine::debit(cash_acct.clone(), amt, ccy, desc.clone());
    let mut cr = JournalLine::credit(deferred_acct.clone(), amt, ccy, desc.clone());
    if let Some(ref dims) = req.dimensions {
        dr = dr.with_dimensions(dims.clone());
        cr = cr.with_dimensions(dims.clone());
    }
    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("DEP:{dep_id}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![dr, cr],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let meta = CustomerDepositMetaPayload {
        deposit_id: dep_id.to_string(),
        date: req.date,
        customer_id: req.customer_id.trim().to_string(),
        customer_name: customer_name_clean,
        original_amount: amt,
        deposit_account: cash_acct.clone(),
        deferred_revenue_account: deferred_acct.clone(),
        target_revenue_account: target_rev.clone(),
        reference_order_id: req
            .reference_order_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        description: desc.clone(),
        journal_entry_id: posted.entry.id.clone(),
    };
    let meta_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_customer_deposit",
        dep_id,
        "books.customer_deposit_recorded",
        serde_json::to_value(&meta)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append_expected_all(
        &[("books_customer_deposit", dep_id, 0), ("journal", &je_id, 0)],
        &[je_ev, meta_ev],
    )?;

    Ok(CustomerDepositRecord {
        deposit_id: dep_id.to_string(),
        date: req.date,
        customer_id: meta.customer_id,
        customer_name: meta.customer_name,
        original_amount: amt,
        recognized_amount: Decimal::ZERO,
        remaining_amount: amt,
        status: "open".to_string(),
        deposit_account: cash_acct,
        deferred_revenue_account: deferred_acct,
        target_revenue_account: target_rev,
        reference_order_id: meta.reference_order_id,
        description: desc,
        journal_entry_id: posted.entry.id,
        recognitions: Vec::new(),
    })
}

/// Recognizes earned revenue from a `2400 Deferred Revenue` deposit (`Dr 2400 / Cr 4000|4300`)
/// OR applies the deposit against an open customer invoice (`Dr 2400 / Cr 1200 AR`). Enforces an
/// over-application guard and strict idempotency by `recognition_id`.
pub fn recognize_customer_deposit(
    ws: &BooksWorkspace,
    req: RecognizeCustomerDepositRequest,
) -> ErpResult<CustomerDepositRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.deposits.recognize")?;
    let dep_id = req.deposit_id.trim();
    if dep_id.is_empty() {
        return Err(ErpError::Validation(
            "deposit_id must not be empty".into(),
        ));
    }
    let generated_rec_id;
    let rec_id = {
        let trimmed = req.recognition_id.trim();
        if trimmed.is_empty() {
            generated_rec_id = format!("REC-{}", &uuid::Uuid::now_v7().to_string()[..8]);
            generated_rec_id.as_str()
        } else {
            trimmed
        }
    };
    let ccy = ws.currency();
    let amt = round_ccy(req.amount, ccy);
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "recognition amount must be positive".into(),
        ));
    }

    let mut dep = list_customer_deposits(ws)?
        .into_iter()
        .find(|d| d.deposit_id == dep_id)
        .ok_or_else(|| ErpError::NotFound(format!("customer deposit '{dep_id}' not found")))?;

    if let Some(prev) = dep
        .recognitions
        .iter()
        .find(|r| r.recognition_id == rec_id)
    {
        if prev.amount == amt && prev.date == req.date {
            return Ok(dep);
        }
        return Err(ErpError::Validation(format!(
            "recognition_id '{rec_id}' already exists on deposit '{dep_id}' with different amount/date"
        )));
    }
    if amt > dep.remaining_amount {
        return Err(ErpError::Validation(format!(
            "cannot recognize {amt} from deposit '{dep_id}': only {} remains unearned",
            dep.remaining_amount
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let memo = if req.memo.trim().is_empty() {
        format!("Recognize customer deposit {dep_id} ({rec_id})")
    } else {
        req.memo.trim().to_string()
    };

    let (offset_account, applied_invoice_id, je_id) = if let Some(ref inv_id_raw) = req
        .apply_to_invoice_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let settled = engine.post_ar_receipt(
            ws.store(),
            &actor,
            &ArReceiptRequest {
                receipt_id: format!("DEPAPL-{rec_id}"),
                company: ws.company().clone(),
                invoice_id: (*inv_id_raw).to_string(),
                receipt_date: req.date,
                amount: amt,
                currency: ccy,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: Some(dep.deferred_revenue_account.clone()),
                reference: memo.clone(),
            },
        )?;
        (
            AccountCode::from(accounts::ACCOUNTS_RECEIVABLE),
            Some((*inv_id_raw).to_string()),
            settled.journal.entry.id,
        )
    } else {
        let rev_acct = match req
            .revenue_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => require_active_account(&catalog, c)?.code,
            None => dep
                .target_revenue_account
                .clone()
                .unwrap_or_else(|| AccountCode::from(accounts::PRODUCT_REVENUE)),
        };
        let mut dr = JournalLine::debit(
            dep.deferred_revenue_account.clone(),
            amt,
            ccy,
            memo.clone(),
        );
        let mut cr = JournalLine::credit(rev_acct.clone(), amt, ccy, memo.clone());
        if let Some(ref dims) = req.dimensions {
            dr = dr.with_dimensions(dims.clone());
            cr = cr.with_dimensions(dims.clone());
        }
        let je_id = format!("DEPREC-{rec_id}");
        let entry = JournalEntry {
            id: je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("DEPREC:{dep_id}:{rec_id}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![dr, cr],
            posted_by: actor.id.clone(),
        };
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        (rev_acct, None, posted.entry.id)
    };

    let rec = CustomerDepositRecognitionRecord {
        recognition_id: rec_id.to_string(),
        deposit_id: dep_id.to_string(),
        date: req.date,
        amount: amt,
        offset_account,
        applied_invoice_id,
        memo,
        journal_entry_id: je_id,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_customer_deposit",
        dep_id,
        "books.customer_deposit_recognized",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;

    dep.recognized_amount += amt;
    dep.remaining_amount -= amt;
    dep.status = if dep.remaining_amount.is_zero() {
        "recognized".to_string()
    } else {
        "partially_recognized".to_string()
    };
    dep.recognitions.push(rec);
    Ok(dep)
}

/// Lists all customer deposits / prepaid seasonal retainers with remaining unearned balances.
pub fn list_customer_deposits(ws: &BooksWorkspace) -> ErpResult<Vec<CustomerDepositRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_customer_deposit".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|e| e.seq);

    let mut by_id: BTreeMap<String, CustomerDepositRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.customer_deposit_recorded" => {
                if let Ok(m) = serde_json::from_value::<CustomerDepositMetaPayload>(ev.payload) {
                    by_id.insert(
                        m.deposit_id.clone(),
                        CustomerDepositRecord {
                            deposit_id: m.deposit_id,
                            date: m.date,
                            customer_id: m.customer_id,
                            customer_name: m.customer_name,
                            original_amount: m.original_amount,
                            recognized_amount: Decimal::ZERO,
                            remaining_amount: m.original_amount,
                            status: "open".to_string(),
                            deposit_account: m.deposit_account,
                            deferred_revenue_account: m.deferred_revenue_account,
                            target_revenue_account: m.target_revenue_account,
                            reference_order_id: m.reference_order_id,
                            description: m.description,
                            journal_entry_id: m.journal_entry_id,
                            recognitions: Vec::new(),
                        },
                    );
                }
            }
            "books.customer_deposit_recognized" => {
                if let Ok(rec) = serde_json::from_value::<CustomerDepositRecognitionRecord>(ev.payload)
                    && let Some(dep) = by_id.get_mut(&rec.deposit_id)
                {
                    dep.recognized_amount += rec.amount;
                    dep.remaining_amount = (dep.original_amount - dep.recognized_amount).max(Decimal::ZERO);
                    dep.status = if dep.remaining_amount.is_zero() {
                        "recognized".to_string()
                    } else {
                        "partially_recognized".to_string()
                    };
                    dep.recognitions.push(rec);
                }
            }
            _ => {}
        }
    }
    Ok(by_id.into_values().collect())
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
    if gross_charges.is_zero() && total_refunds.is_zero() && fee_amt.is_zero() && net_dep.is_zero()
    {
        return Err(ErpError::Validation(format!(
            "payout '{payout_id}' must contain non-zero settlement activity"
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

    let mut payout_lines = Vec::new();
    if net_dep > Decimal::ZERO {
        payout_lines.push(JournalLine::debit(
            bank_acct.code.clone(),
            net_dep,
            ccy,
            format!("Processor payout deposit {payout_id}"),
        ));
    } else if net_dep < Decimal::ZERO {
        payout_lines.push(JournalLine::credit(
            bank_acct.code.clone(),
            -net_dep,
            ccy,
            format!("Processor negative payout debit {payout_id}"),
        ));
    }
    if fee_amt > Decimal::ZERO {
        payout_lines.push(JournalLine::debit(
            fee_acct.code.clone(),
            fee_amt,
            ccy,
            format!("Payment processing fee on payout {payout_id}"),
        ));
    }
    if expected_clearing > Decimal::ZERO {
        payout_lines.push(JournalLine::credit(
            proc_acct.code.clone(),
            expected_clearing,
            ccy,
            format!("Clear processor settlement {payout_id}"),
        ));
    } else if expected_clearing < Decimal::ZERO {
        payout_lines.push(JournalLine::debit(
            proc_acct.code.clone(),
            -expected_clearing,
            ccy,
            format!("Clear negative processor settlement {payout_id}"),
        ));
    }
    staged_proc_delta -= expected_clearing;

    let has_payout_je = !payout_lines.is_empty();
    if has_payout_je {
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
    }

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

    let mut expected: Vec<(&str, &str, u64)> = vec![("books_payout", payout_id, 0)];
    if has_payout_je {
        expected.push(("journal", &payout_je_id, 0));
    }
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
                .map(|(_, url)| url)
                .or_else(|| {
                    if open_amt > Decimal::ZERO {
                        m.payment_link_url.clone()
                    } else {
                        None
                    }
                }),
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
            customer_po: m.customer_po,
            line_details: m.line_details,
            gross_revenue: if m.gross_revenue.is_zero() && m.total_deductions.is_zero() {
                m.subtotal
            } else {
                m.gross_revenue
            },
            total_deductions: m.total_deductions,
            ship_to_street: m.ship_to_street,
            ship_to_city: m.ship_to_city,
            ship_to_state: m.ship_to_state,
            ship_to_postal_code: m.ship_to_postal_code,
            ship_to_country: m.ship_to_country,
            marketplace_facilitator: m.marketplace_facilitator,
            amount_paid: round_ccy((m.grand_total - open_amt).max(Decimal::ZERO), ws.currency()),
            deposit_credit_applied: m.deposit_credit_applied,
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
            customer_po: None,
            line_details: Vec::new(),
            gross_revenue: it.original_amount,
            total_deductions: Decimal::ZERO,
            ship_to_street: None,
            ship_to_city: None,
            ship_to_state: None,
            ship_to_postal_code: None,
            ship_to_country: None,
            marketplace_facilitator: false,
            amount_paid: round_ccy(
                (it.original_amount - it.open_amount).max(Decimal::ZERO),
                ws.currency(),
            ),
            deposit_credit_applied: Decimal::ZERO,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::purchasing::{
        CreatePoRequest, ReceivePoRequest, create_purchase_order, receive_purchase_order,
    };
    use crate::tax_payroll::{UpsertTaxProfileRequest, upsert_tax_profile};
    use crate::vault::CreateCompanyRequest;
    use bomcad_erp_core::Currency;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff {
            confirmed: true,
            actor_id: Some("priya".into()),
            display_name: Some("Priya Hardware".into()),
            role: Some("Owner".into()),
        }
    }

    #[test]
    fn invoice_v3_shipto_50state_tax_zero_dollar_warranty_rma_and_deferred_deposits() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("d2c-v3"),
            CreateCompanyRequest {
                legal_name: "DriftSense Hardware Inc.".into(),
                company_code: "DRIFT".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: Some("Overland Park".into()),
                state: Some("KS".into()),
                postal_code: Some("66210".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-D2C".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        upsert_tax_profile(
            &ws,
            UpsertTaxProfileRequest {
                nexus_states: vec!["KS".into(), "NE".into(), "MO".into()],
                ..Default::default()
            }
            .with_sign_off(owner()),
        )
        .unwrap();

        // 1. Invoice V3 with ship-to NE (auto 50-state tax) + persisted live HTTPS payment link!
        let inv_ne = create_customer_invoice_v3(
            &ws,
            CreateInvoiceV3Request {
                invoice_id: "INV-NE-001".into(),
                date: d(2026, 6, 10),
                due_date: None,
                customer_id: "C-OMAHA".into(),
                customer_name: "Omaha Drone Club".into(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: Some("PO-44".into()),
                revenue_account: None,
                lines: vec![InvoiceLineV2 {
                    part_id: "DS-PRO".into(),
                    description: "DriftSense Pro Sensor".into(),
                    quantity: dec("2"),
                    unit_price: dec("250.00"),
                    is_service: false,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                }],
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                ship_to_street: Some("1200 Farnam St".into()),
                ship_to_city: Some("Omaha".into()),
                ship_to_state: Some("NE".into()),
                ship_to_postal_code: Some("68102".into()),
                ship_to_country: Some("US".into()),
                marketplace_facilitator: false,
                auto_calculate_tax: true,
                item_category: Some(TaxableCategory::TangibleGoods),
                exemption_certificate_id: None,
                nexus_states: vec![],
                payment_link_url: Some("https://checkout.stripe.com/c/pay/cs_live_123456".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(inv_ne.ship_to_state.as_deref(), Some("NE"));
        assert_eq!(inv_ne.ship_to_postal_code.as_deref(), Some("68102"));
        assert!(inv_ne.tax_amount > Decimal::ZERO, "NE ship-to auto tax must be > 0");
        assert_eq!(
            inv_ne.payment_link_url.as_deref(),
            Some("https://checkout.stripe.com/c/pay/cs_live_123456")
        );

        // Marketplace facilitator invoice -> $0.00 seller sales tax payable!
        let inv_mkt = create_customer_invoice_v3(
            &ws,
            CreateInvoiceV3Request {
                invoice_id: "INV-AMZ-001".into(),
                date: d(2026, 6, 11),
                due_date: None,
                customer_id: "C-AMZ".into(),
                customer_name: "Amazon Marketplace".into(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: None,
                revenue_account: None,
                lines: vec![InvoiceLineV2 {
                    part_id: "DS-PRO".into(),
                    description: "DriftSense Pro Sensor".into(),
                    quantity: dec("1"),
                    unit_price: dec("250.00"),
                    is_service: false,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                }],
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                ship_to_street: None,
                ship_to_city: Some("Overland Park".into()),
                ship_to_state: Some("KS".into()),
                ship_to_postal_code: Some("66210".into()),
                ship_to_country: Some("US".into()),
                marketplace_facilitator: true,
                auto_calculate_tax: true,
                item_category: None,
                exemption_certificate_id: None,
                nexus_states: vec![],
                payment_link_url: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(inv_mkt.marketplace_facilitator);
        assert_eq!(inv_mkt.tax_amount, Decimal::ZERO);

        // 2. Build 2 FG units ($80 each), ship 1, then run a $0.00 Warranty RMA Exchange
        //    (defective unit -> 1340 Quarantine, replacement unit -> 1320 FG relieved to 5620 Warranty)!
        create_purchase_order(
            &ws,
            CreatePoRequest {
                po_id: "PO-PCB-1".into(),
                date: d(2026, 6, 1),
                vendor_id: "V-PCB".into(),
                vendor_name: "Circuit Fab".into(),
                part_id: "PCB-1".into(),
                description: "Main PCB".into(),
                quantity: dec("2"),
                unit_price: dec("80.00"),
                sign_off: owner(),
            },
        )
        .unwrap();
        receive_purchase_order(
            &ws,
            ReceivePoRequest {
                receipt_id: "GR-PCB-1".into(),
                po_id: "PO-PCB-1".into(),
                date: d(2026, 6, 2),
                lot_id: "LOT-PCB-1".into(),
                quantity: dec("2"),
                unit_cost: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        record_build(
            &ws,
            RecordBuildRequest {
                work_order_id: "WO-DS-1".into(),
                date: d(2026, 6, 3),
                component_part: "PCB-1".into(),
                component_lot: "LOT-PCB-1".into(),
                finished_part: "DS-PRO".into(),
                revision: "A".into(),
                units: dec("2"),
                component_qty_per_unit: dec("1"),
                serials: vec!["SN-001".into(), "SN-002".into()],
                sign_off: owner(),
            },
        )
        .unwrap();
        ship_goods(
            &ws,
            ShipGoodsRequest {
                shipment_id: "SHIP-1".into(),
                work_order_id: "WO-DS-1".into(),
                date: d(2026, 6, 4),
                units: dec("1"),
                serials: vec!["SN-001".into()],
                sign_off: owner(),
            },
        )
        .unwrap();

        let rma = record_warranty_rma_exchange(
            &ws,
            WarrantyRmaExchangeRequest {
                rma_id: "RMA-WARR-001".into(),
                date: d(2026, 6, 15),
                customer_id: "C-OMAHA".into(),
                customer_name: "Omaha Drone Club".into(),
                description: "DOA sensor swap".into(),
                original_invoice_id: None,
                rma_restock: Some(RmaRestockInput {
                    part_id: "DS-PRO".into(),
                    quantity: dec("1"),
                    destination: "quarantine".into(),
                    lot_id: Some("LOT-PCB-1".into()),
                    serial_no: Some("SN-001".into()),
                    shipment_id: Some("SHIP-1".into()),
                    unit_cost: None,
                }),
                scrap_returned_unit: true,
                replacement_part_id: Some("DS-PRO".into()),
                replacement_quantity: Some(dec("1")),
                replacement_lot_id: Some("LOT-PCB-1".into()),
                replacement_serial_no: Some("SN-002".into()),
                warranty_expense_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(rma.status, "warranty_exchange");
        assert_eq!(rma.grand_total, Decimal::ZERO);

        // Verify 5620 Warranty & RMA Expense absorbed $80 replacement cost AND StockLedger reconciles 0.00!
        let stock = list_stock(&ws, d(2026, 6, 30)).unwrap();
        assert!(stock.reconciles_to_gl, "StockLedger must reconcile to GL 0.00 after warranty RMA exchange");
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine.trial_balance(ws.store(), ws.company(), d(2026, 6, 30)).unwrap();
        assert_eq!(tb.account_debit_minus_credit("5620"), dec("80.00"));

        // 3. 2400 Deferred Revenue: record $600 customer deposit -> recognize $200 to revenue -> apply $400 to invoice -> guard over-application!
        let dep = record_customer_deposit(
            &ws,
            RecordCustomerDepositRequest {
                deposit_id: "DEP-SEASON-1".into(),
                date: d(2026, 6, 1),
                customer_id: "C-OMAHA".into(),
                customer_name: "Omaha Drone Club".into(),
                amount: dec("600.00"),
                deposit_account: "1100".into(),
                deferred_revenue_account: None,
                target_revenue_account: Some("4000".into()),
                reference_order_id: Some("PREORDER-99".into()),
                description: "Pre-order deposit".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(dep.remaining_amount, dec("600.00"));

        let dep2 = recognize_customer_deposit(
            &ws,
            RecognizeCustomerDepositRequest {
                recognition_id: "REC-1".into(),
                deposit_id: "DEP-SEASON-1".into(),
                date: d(2026, 6, 12),
                amount: dec("200.00"),
                revenue_account: None,
                apply_to_invoice_id: None,
                memo: "Recognize partial milestone".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(dep2.remaining_amount, dec("400.00"));
        assert_eq!(dep2.status, "partially_recognized");

        // Over-application guard MUST reject $450 when only $400 remains!
        assert!(
            recognize_customer_deposit(
                &ws,
                RecognizeCustomerDepositRequest {
                    recognition_id: "REC-OVER".into(),
                    deposit_id: "DEP-SEASON-1".into(),
                    date: d(2026, 6, 13),
                    amount: dec("450.00"),
                    revenue_account: None,
                    apply_to_invoice_id: None,
                    memo: "Over-apply".into(),
                    dimensions: None,
                    sign_off: owner(),
                },
            )
            .is_err()
        );

        let dep3 = recognize_customer_deposit(
            &ws,
            RecognizeCustomerDepositRequest {
                recognition_id: "REC-2".into(),
                deposit_id: "DEP-SEASON-1".into(),
                date: d(2026, 6, 14),
                amount: dec("400.00"),
                revenue_account: None,
                apply_to_invoice_id: Some("INV-NE-001".into()),
                memo: "Apply remaining deposit to invoice".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(dep3.remaining_amount, Decimal::ZERO);
        assert_eq!(dep3.status, "recognized");
        let tb2 = engine.trial_balance(ws.store(), ws.company(), d(2026, 6, 30)).unwrap();
        assert_eq!(tb2.account_debit_minus_credit("2400"), Decimal::ZERO);
    }

    #[test]
    fn create_invoice_v4_applies_deposit_credit_against_deferred_revenue_and_ar() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("inv-deposit-credit"),
            CreateCompanyRequest {
                legal_name: "Cedar Ridge Orchard LLC".into(),
                company_code: "CRO1".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: Some("Traverse City".into()),
                state: Some("MI".into()),
                postal_code: Some("49686".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-DEP".into(),
                date: d(2026, 5, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("5000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("5000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        record_customer_deposit(
            &ws,
            RecordCustomerDepositRequest {
                deposit_id: "DEP-FARM-1".into(),
                date: d(2026, 5, 5),
                customer_id: "CUST-MILL".into(),
                customer_name: "Cider Mill Buyer".into(),
                amount: dec("250.00"),
                deposit_account: "1100".into(),
                deferred_revenue_account: Some("2400".into()),
                target_revenue_account: Some("4000".into()),
                reference_order_id: None,
                description: "Prepayment".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let mut req: CreateInvoiceV4Request = CreateInvoiceRequest {
            invoice_id: "INV-DEP-100".into(),
            date: d(2026, 5, 15),
            due_date: Some(d(2026, 6, 14)),
            customer_id: "CUST-MILL".into(),
            customer_name: "Cider Mill Buyer".into(),
            shipment_id: None,
            estimate_id: None,
            revenue_account: Some("4000".into()),
            lines: vec![InvoiceLineInput {
                part_id: "CIDER-LOT".into(),
                description: "Fresh pressed cider".into(),
                quantity: dec("10"),
                unit_price: dec("100.00"),
                is_service: false,
            }],
            tax_amount: Some(dec("0.00")),
            tax_note: String::new(),
            sign_off: owner(),
        }
        .into();
        req.deposit_credit_applied = Some(dec("250.00"));

        let inv = create_customer_invoice_v4(&ws, req).unwrap();
        assert_eq!(inv.grand_total, dec("1000.00"));
        assert_eq!(inv.deposit_credit_applied, dec("250.00"));
        assert_eq!(inv.amount_paid, dec("250.00"));
        assert_eq!(inv.open_amount, dec("750.00"));
        assert_eq!(inv.status, "partial");

        let report = list_customer_invoices(&ws, d(2026, 5, 31)).unwrap();
        assert!(report.reconciles_to_gl);
        assert_eq!(report.total_open_invoices, dec("750.00"));
        assert_eq!(report.gl_ar_balance, dec("750.00"));
        let listed = report
            .invoices
            .iter()
            .find(|i| i.invoice_id == "INV-DEP-100")
            .unwrap();
        assert_eq!(listed.open_amount, dec("750.00"));
        assert_eq!(listed.amount_paid, dec("250.00"));
        assert_eq!(listed.deposit_credit_applied, dec("250.00"));

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine.trial_balance(ws.store(), ws.company(), d(2026, 5, 31)).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("2400"), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit("1200"), dec("750.00"));
    }

    trait WithSignOff {
        fn with_sign_off(self, so: ActionSignOff) -> Self;
    }
    impl WithSignOff for UpsertTaxProfileRequest {
        fn with_sign_off(mut self, so: ActionSignOff) -> Self {
            self.sign_off = so;
            self
        }
    }
}

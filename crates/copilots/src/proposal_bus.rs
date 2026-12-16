//! Unified Cross-Domain `ProposalBus` with Deterministic Rust Verification Gates.
//!
//! Replaces in-app LLM/chat orchestration with a fail-closed, event-sourced proposal bus spanning
//! **Books**, **Operations**, and **Engineering** (`WorkspaceArea`):
//! - External agent harnesses (Claude Code, Antigravity, Codex, OpenCode) or deterministic Rust
//!   analyzers stage proposals via [`ProposalBus::propose`] / [`ProposalBus::propose_idempotent`].
//! - Every proposal runs through deterministic Rust verification gates ([`verify_proposal`])
//!   BEFORE reaching [`ProposalStatus::PendingApproval`] (balanced `DR == CR` journals, live COA
//!   account existence, positive qty/unit-cost checks, company/plant scope checks, unrestricted
//!   cross-plant stock checks excluding `ProjectQStock`, and real 3D `bomcad-fit` clearance/clash
//!   checks when geometry is supplied).
//! - Every proposal receives a clickable [`DeepLink`] (`web_path` + `bomcad://` URI) so external
//!   harnesses can hand the review screen directly to a human.
//! - **Strict RBAC**: `Role::Agent` (`is_agent_only_actor`) and read-only `Role::Auditor` are
//!   strictly rejected (`ErpError::Unauthorized`) BEFORE proposal lookup on [`ProposalBus::approve`],
//!   [`ProposalBus::approve_batch`], [`ProposalBus::reject`], and [`ProposalBus::execute`].
//! - **Idempotent Execution**: [`ProposalBus::execute`] replays persisted `proposal.executed` /
//!   `proposal.execution_claimed` events and uses optimistic concurrency so a proposal can NEVER
//!   execute twice.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};
use uuid::Uuid;

use bomcad_books::{
    AccountRole, ActionSignOff, BankSplitLineInput, BatchInvoicingMode, BatchInvoicingRequest,
    BillLineInput, BooksBuildComponent, BooksBuildRecord, BooksEstimate, BooksWorkspace,
    BuildComponentInput, CreateEstimateV2Request, CreateFromLineRequest, CreateInvoiceV3Request,
    CreatePoV2Request, CreateSplitFromLineRequest, EstimateMode, EstimateOptionTotal,
    InvoiceLineInput, InvoiceLineV2, PoLineInput, RecordBillV2Request, RecordBuildV2Request,
    create_and_match_from_statement, create_customer_invoice_v3, create_estimate,
    create_purchase_order, create_split_and_match_from_statement, dispatch_json_with_workspace,
    is_read_only_books_op, list_service_customers, list_statement_lines, load_accounts_catalog,
    record_build, record_vendor_bill, run_batch_invoicing,
};
use bomcad_compliance::UsRateTable;
use bomcad_compliance::us_tax::{TaxableCategory, evaluate_category_taxability};
use bomcad_erp_core::contracts::{
    DeepLink, ProposalRecord, ProposalSource, ProposalStatus, ProposalVerification,
    VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{
    AccountCode, AccountType, Actor, Authorizer, CompanyCode, CostCenter, Currency, DimensionTags,
    ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, FiscalPeriod, JournalEntry,
    JournalLine, LotId, Money, PartId, PeriodStatus, Permission, PlantId, Qty, Revision, Role,
    SerialNo, StorageLocation, Unit, VendorId, WbsId, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_fit::{CONTACT_RESIDUE_MM3, Options as FitOptions};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_master::{
    BomLineRecord, BomRecord, CompanyRecord, CustomerRecord, EcoBomChangeRecord, EcoRecord,
    ItemRecord, LandedCostAllocationMethod, LandedCostLine, ListQuery, MasterStore, PlantRecord,
    PoLineRecord, PurchaseOrderRecord, PurchaseOrderStatus, RoutingRecord, SalesOrderNoteRecord,
    SalesOrderRecord, WorkOrderRecord,
};
use bomcad_ops::{OpsEngine, WorkOrderId};
use bomcad_platform_db::{EcoRow, StoRow, TenantDb};
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_scene::{Format, Scene, Solid, Units, Up};

use crate::queue::{
    EVENT_AP_INVOICE_BLOCKED, EVENT_BOM_SUBSTITUTE_SWAPPED, EVENT_SAP_B1_STOCKOUT_RESCUED,
    EVENT_SAP_BOM_CYCLE_BROKEN, EVENT_SAP_COUNTERPARTY_CREATED, EVENT_SAP_IC_PRICE_ALIGNED,
    EVENT_SAP_UOM_STANDARDIZED, EVENT_STO_CREATED, has_human_decision_role, is_agent_only_actor,
};
use crate::shortage::{SubstituteFitSpec, evaluate_substitute_geometry};

pub const PROPOSAL_AGGREGATE_TYPE: &str = "proposal";
pub const EVENT_PROPOSAL_CREATED: &str = "proposal.created";
pub const EVENT_PROPOSAL_APPROVED: &str = "proposal.approved";
pub const EVENT_PROPOSAL_REJECTED: &str = "proposal.rejected";
pub const EVENT_PROPOSAL_EXECUTION_CLAIMED: &str = "proposal.execution_claimed";
pub const EVENT_PROPOSAL_EXECUTION_FAILED: &str = "proposal.execution_failed";
pub const EVENT_PROPOSAL_EXECUTED: &str = "proposal.executed";

pub const EVENT_ECO_PROPOSAL_RELEASED: &str = "eco.proposal_released";
pub const EVENT_SAP_REPAIR_APPLIED: &str = "sap.repair_applied";

/// Canonical cross-domain proposal kinds supported by [`ProposalBus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    // Books
    BankCategorizations,
    VendorBill,
    Quote,
    BatchInvoices,
    Journal,
    Build,
    // Operations
    PurchaseOrder,
    StockTransfer,
    BomSubstitute,
    InvoiceThreeWayBlock,
    SapRepair,
    ReschedulePo,
    CancelPo,
    RescheduleWo,
    CreditRelease,
    BlockRelease,
    PricingApproval,
    // Engineering
    EcoProposal,
}

impl ProposalKind {
    /// Parses a canonical short kind (e.g. `"journal"`, `"purchase_order"`, `"eco_proposal"`)
    /// or area-prefixed alias (e.g. `"books.journal"`, `"operations.bom_build"`, `"operations.stock_transfer"`).
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let stripped = lower
            .strip_prefix("books.")
            .or_else(|| lower.strip_prefix("operations."))
            .or_else(|| lower.strip_prefix("ops."))
            .or_else(|| lower.strip_prefix("engineering."))
            .or_else(|| lower.strip_prefix("eng."))
            .unwrap_or(&lower);
        match stripped {
            "bank_categorizations" | "bank_categorization" => Some(Self::BankCategorizations),
            "vendor_bill" | "post_bill" | "ap_bill" => Some(Self::VendorBill),
            "quote" | "estimate" => Some(Self::Quote),
            "batch_invoices" | "batch_invoice" => Some(Self::BatchInvoices),
            "journal" | "manual_journal" | "journal_entry" => Some(Self::Journal),
            "build" | "assembly_build" | "bom_build" => Some(Self::Build),
            "purchase_order" | "draft_po" | "po" => Some(Self::PurchaseOrder),
            "stock_transfer" | "sto" | "intercompany_sto" => Some(Self::StockTransfer),
            "bom_substitute" | "substitute_swap" => Some(Self::BomSubstitute),
            "invoice_three_way_block" | "invoice_block" => Some(Self::InvoiceThreeWayBlock),
            "sap_repair" | "sap_dirty_data_repair" => Some(Self::SapRepair),
            "reschedule_po" | "po_reschedule" => Some(Self::ReschedulePo),
            "cancel_po" | "po_cancel" => Some(Self::CancelPo),
            "reschedule_wo" | "wo_reschedule" => Some(Self::RescheduleWo),
            "credit_release" | "so_credit_release" | "release_credit" => Some(Self::CreditRelease),
            "block_release" | "so_block_release" | "release_block" => Some(Self::BlockRelease),
            "pricing_approval" | "margin_override" | "so_pricing_approval" => {
                Some(Self::PricingApproval)
            }
            "eco_proposal" | "eco" => Some(Self::EcoProposal),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BankCategorizations => "bank_categorizations",
            Self::VendorBill => "vendor_bill",
            Self::Quote => "quote",
            Self::BatchInvoices => "batch_invoices",
            Self::Journal => "journal",
            Self::Build => "build",
            Self::PurchaseOrder => "purchase_order",
            Self::StockTransfer => "stock_transfer",
            Self::BomSubstitute => "bom_substitute",
            Self::InvoiceThreeWayBlock => "invoice_three_way_block",
            Self::SapRepair => "sap_repair",
            Self::ReschedulePo => "reschedule_po",
            Self::CancelPo => "cancel_po",
            Self::RescheduleWo => "reschedule_wo",
            Self::CreditRelease => "credit_release",
            Self::BlockRelease => "block_release",
            Self::PricingApproval => "pricing_approval",
            Self::EcoProposal => "eco_proposal",
        }
    }

    pub const fn area(self) -> WorkspaceArea {
        match self {
            Self::BankCategorizations
            | Self::VendorBill
            | Self::Quote
            | Self::BatchInvoices
            | Self::Journal
            | Self::Build
            | Self::CreditRelease
            | Self::PricingApproval => WorkspaceArea::Books,
            Self::PurchaseOrder
            | Self::StockTransfer
            | Self::BomSubstitute
            | Self::InvoiceThreeWayBlock
            | Self::SapRepair
            | Self::ReschedulePo
            | Self::CancelPo
            | Self::RescheduleWo
            | Self::BlockRelease => WorkspaceArea::Operations,
            Self::EcoProposal => WorkspaceArea::Engineering,
        }
    }

    /// Returns `true` when `area` is an accepted workspace area for `self`.
    /// `Build`, `CreditRelease`, `BlockRelease`, and `PricingApproval` span both Books (Finance/AR) and Operations (Sales/Manufacturing).
    pub const fn accepts_area(self, area: WorkspaceArea) -> bool {
        match self {
            Self::Build
            | Self::CreditRelease
            | Self::BlockRelease
            | Self::PricingApproval => {
                matches!(area, WorkspaceArea::Books | WorkspaceArea::Operations)
            }
            _ => matches!(
                (self.area(), area),
                (WorkspaceArea::Books, WorkspaceArea::Books)
                    | (WorkspaceArea::Operations, WorkspaceArea::Operations)
                    | (WorkspaceArea::Engineering, WorkspaceArea::Engineering)
            ),
        }
    }

    /// Default human approval roles for this proposal kind.
    pub fn default_required_roles(self) -> Vec<Role> {
        match self {
            Self::BankCategorizations
            | Self::VendorBill
            | Self::BatchInvoices
            | Self::Journal
            | Self::CreditRelease
            | Self::PricingApproval => vec![Role::Accountant, Role::Admin],
            Self::Quote => vec![Role::SalesRep, Role::Accountant, Role::Admin],
            Self::Build => vec![Role::Planner, Role::Accountant, Role::Admin],
            Self::PurchaseOrder | Self::ReschedulePo | Self::CancelPo => {
                vec![Role::Buyer, Role::Planner, Role::Admin]
            }
            Self::RescheduleWo => vec![Role::Planner, Role::ShopFloorOperator, Role::Admin],
            Self::BlockRelease => vec![Role::Accountant, Role::Admin],
            Self::StockTransfer => {
                vec![Role::Planner, Role::WarehouseOperator, Role::Buyer, Role::Admin]
            }
            Self::BomSubstitute => vec![Role::Engineer, Role::Admin],
            Self::InvoiceThreeWayBlock => vec![Role::Accountant, Role::Buyer, Role::Admin],
            Self::SapRepair => {
                vec![Role::Admin, Role::Buyer, Role::Accountant, Role::Engineer]
            }
            Self::EcoProposal => vec![Role::Engineer, Role::Admin],
        }
    }
}

// ============================================================================
// Canonical Shared Typed Proposal Payloads (shared across ProposalBus, Server & MCP tools)
// ============================================================================

fn de_dec_flex<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    parse_dec_value(&val)
        .ok_or_else(|| serde::de::Error::custom(format!("invalid decimal value: {val}")))
}

fn de_opt_dec_flex<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(ref s)) if s.trim().is_empty() => Ok(None),
        Some(v) => parse_dec_value(&v)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid optional decimal: {v}"))),
    }
}

fn ser_dec<S>(d: &Decimal, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&d.normalize().to_string())
}

fn ser_opt_dec<S>(d: &Option<Decimal>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match d {
        Some(v) => serializer.serialize_some(&v.normalize().to_string()),
        None => serializer.serialize_none(),
    }
}

fn round_ccy_2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Parses an arbitrary JSON object into [`DimensionTags`], preserving all known structured fields
/// AND capturing any additional string/primitive keys into `DimensionTags::custom`.
pub fn parse_dimensions_value(val: &Value) -> Option<DimensionTags> {
    let obj = val.as_object()?;
    if obj.is_empty() {
        return None;
    }
    let mut dims: DimensionTags = serde_json::from_value(val.clone()).unwrap_or_default();
    const KNOWN_KEYS: &[&str] = &[
        "class",
        "enterprise",
        "field_tract",
        "job_id",
        "property_id",
        "crew_id",
        "tax_line_hint",
        "ledger",
        "profit_center",
        "segment",
        "doc_type",
        "tx_key",
        "clearing_doc",
        "clearing_date",
        "residual_ref",
        "po_number",
        "po_line",
        "group_currency",
        "group_debit",
        "group_credit",
        "custom",
    ];
    for (k, v) in obj {
        if KNOWN_KEYS.contains(&k.as_str()) {
            continue;
        }
        match v {
            Value::String(s) if !s.trim().is_empty() => {
                dims.custom.insert(k.clone(), s.trim().to_string());
            }
            Value::Number(n) => {
                dims.custom.insert(k.clone(), n.to_string());
            }
            Value::Bool(b) => {
                dims.custom.insert(k.clone(), b.to_string());
            }
            _ => {}
        }
    }
    (!dims.is_empty()).then_some(dims)
}

fn merge_dimensions(
    base: Option<DimensionTags>,
    override_dims: Option<DimensionTags>,
) -> Option<DimensionTags> {
    match (base, override_dims) {
        (None, None) => None,
        (Some(b), None) => Some(b),
        (None, Some(o)) => Some(o),
        (Some(mut b), Some(o)) => {
            if o.class.is_some() {
                b.class = o.class;
            }
            if o.enterprise.is_some() {
                b.enterprise = o.enterprise;
            }
            if o.field_tract.is_some() {
                b.field_tract = o.field_tract;
            }
            if o.job_id.is_some() {
                b.job_id = o.job_id;
            }
            if o.property_id.is_some() {
                b.property_id = o.property_id;
            }
            if o.crew_id.is_some() {
                b.crew_id = o.crew_id;
            }
            if o.tax_line_hint.is_some() {
                b.tax_line_hint = o.tax_line_hint;
            }
            if o.ledger.is_some() {
                b.ledger = o.ledger;
            }
            if o.profit_center.is_some() {
                b.profit_center = o.profit_center;
            }
            if o.segment.is_some() {
                b.segment = o.segment;
            }
            if o.doc_type.is_some() {
                b.doc_type = o.doc_type;
            }
            if o.tx_key.is_some() {
                b.tx_key = o.tx_key;
            }
            if o.clearing_doc.is_some() {
                b.clearing_doc = o.clearing_doc;
            }
            if o.clearing_date.is_some() {
                b.clearing_date = o.clearing_date;
            }
            if o.residual_ref.is_some() {
                b.residual_ref = o.residual_ref;
            }
            if o.po_number.is_some() {
                b.po_number = o.po_number;
            }
            if o.po_line.is_some() {
                b.po_line = o.po_line;
            }
            if o.group_currency.is_some() {
                b.group_currency = o.group_currency;
            }
            if o.group_debit.is_some() {
                b.group_debit = o.group_debit;
            }
            if o.group_credit.is_some() {
                b.group_credit = o.group_credit;
            }
            for (k, v) in o.custom {
                b.custom.insert(k, v);
            }
            Some(b)
        }
    }
}

/// Canonical line item inside [`JournalPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalLinePayload {
    #[serde(alias = "account_code")]
    pub account: String,
    #[serde(default, deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub debit: Decimal,
    #[serde(default, deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub credit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, alias = "description", skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, alias = "wbs_id", skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

/// Canonical payload for [`ProposalKind::Journal`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalPayload {
    #[serde(default, alias = "journal_id", skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(default, alias = "date", skip_serializing_if = "Option::is_none")]
    pub posting_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, alias = "period_13_adjustment")]
    pub period_13: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, alias = "wbs_id", skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
    pub lines: Vec<JournalLinePayload>,
}

/// Single split allocation inside [`BankCategorizationItemPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BankCategorizationSplitPayload {
    #[serde(alias = "account_code", alias = "category_account", alias = "offset_account")]
    pub account: String,
    #[serde(deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub amount: Decimal,
    #[serde(default, alias = "description", skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

/// Single bank / credit-card statement line categorization inside [`BankCategorizationsPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BankCategorizationItemPayload {
    #[serde(alias = "statement_line_id")]
    pub line_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(
        default,
        alias = "offset_account",
        alias = "category_account",
        alias = "account",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_code: Option<String>,
    #[serde(
        default,
        alias = "expected_amount",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub amount: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub split_total: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<BankCategorizationSplitPayload>,
    #[serde(default, alias = "posted_date", skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(
        default,
        alias = "description",
        alias = "payee",
        skip_serializing_if = "Option::is_none"
    )]
    pub memo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

/// Canonical payload for [`ProposalKind::BankCategorizations`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BankCategorizationsPayload {
    #[serde(
        default,
        alias = "bank_account_code",
        alias = "bank_account",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_type: Option<String>,
    #[serde(alias = "categorizations", alias = "lines")]
    pub items: Vec<BankCategorizationItemPayload>,
}

/// Single line inside [`VendorBillPayload`].
///
/// NOTE: `line_total` (alias `amount`) is ALWAYS treated as the already-extended line total —
/// NEVER multiplied by `quantity`! Only when `line_total`/`amount` is absent is `quantity * unit_price` computed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VendorBillLinePayload {
    #[serde(
        default,
        alias = "account",
        alias = "expense_account",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_code: Option<String>,
    #[serde(default, alias = "memo", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(
        default,
        alias = "qty",
        alias = "total_qty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub quantity: Option<Decimal>,
    #[serde(
        default,
        alias = "unit_cost",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub unit_price: Option<Decimal>,
    #[serde(
        default,
        alias = "amount",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub line_total: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

impl VendorBillLinePayload {
    /// Resolves the canonical extended line amount without ever multiplying `qty * amount`.
    pub fn resolved_line_total(&self) -> ErpResult<Decimal> {
        if let Some(lt) = self.line_total {
            if lt == Decimal::ZERO {
                return Err(ErpError::Validation(
                    "vendor bill line amount/line_total must be non-zero".into(),
                ));
            }
            return Ok(round_ccy_2(lt));
        }
        let qty = self.quantity.unwrap_or(Decimal::ONE);
        if qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "vendor bill line quantity must be positive, got {qty}"
            )));
        }
        let up = self.unit_price.ok_or_else(|| {
            ErpError::Validation(
                "vendor bill line requires either line_total/amount or positive unit_price/unit_cost"
                    .into(),
            )
        })?;
        if up <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "vendor bill line unit_price must be positive, got {up}"
            )));
        }
        let ext = qty
            .checked_mul(up)
            .ok_or_else(|| ErpError::Validation("vendor bill line qty * unit_price overflow".into()))?;
        Ok(round_ccy_2(ext))
    }
}

/// Canonical payload for [`ProposalKind::VendorBill`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VendorBillPayload {
    #[serde(default, alias = "invoice_id", skip_serializing_if = "Option::is_none")]
    pub bill_id: Option<String>,
    #[serde(default, alias = "vendor", skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(default, alias = "bill_date", skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
    pub lines: Vec<VendorBillLinePayload>,
}

/// Single line or mutually exclusive quantity-break tier inside [`QuotePayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuoteLinePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, alias = "tier_label", skip_serializing_if = "Option::is_none")]
    pub option_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(alias = "qty", deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub quantity: Decimal,
    #[serde(
        alias = "unit_cost",
        alias = "rate",
        deserialize_with = "de_dec_flex",
        serialize_with = "ser_dec"
    )]
    pub unit_price: Decimal,
    #[serde(
        default,
        alias = "setup_nre_fee",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub setup_fee: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time: Option<String>,
    #[serde(default)]
    pub is_service: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
}

/// Canonical payload for [`ProposalKind::Quote`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotePayload {
    #[serde(default, alias = "estimate_id", skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default, alias = "customer", skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<String>,
    /// `"standard"` (additive lines) or `"qty_breaks"` / `"quantity_breaks"` (mutually exclusive tiers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(
        default,
        alias = "setup_nre_fee",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub setup_fee: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub estimated_tax: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<QuoteLinePayload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<QuoteLinePayload>,
}

impl QuotePayload {
    pub fn is_qty_breaks(&self) -> bool {
        if let Some(ref m) = self.mode {
            let lower = m.trim().to_ascii_lowercase();
            if matches!(lower.as_str(), "qty_breaks" | "quantity_breaks" | "tiers") {
                return true;
            }
            if lower == "standard" && self.tiers.is_empty() {
                return false;
            }
        }
        if !self.tiers.is_empty() {
            return true;
        }
        self.lines.len() > 1
            && self
                .lines
                .iter()
                .all(|l| l.option_label.as_deref().is_some_and(|s| !s.trim().is_empty()))
    }

    pub fn effective_rows(&self) -> &[QuoteLinePayload] {
        if !self.tiers.is_empty() {
            &self.tiers
        } else {
            &self.lines
        }
    }
}

/// Single line inside [`BatchInvoiceItemPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchInvoiceLinePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, alias = "service_description", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        alias = "qty",
        alias = "total_qty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub quantity: Option<Decimal>,
    #[serde(
        default,
        alias = "unit_cost",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub unit_price: Option<Decimal>,
    #[serde(
        default,
        alias = "amount",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub line_total: Option<Decimal>,
    #[serde(default)]
    pub is_service: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

/// Single invoice entry inside [`BatchInvoicesPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchInvoiceItemPayload {
    #[serde(default, alias = "id", skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    #[serde(default, alias = "description", skip_serializing_if = "Option::is_none")]
    pub service_description: Option<String>,
    #[serde(
        default,
        alias = "qty",
        alias = "total_qty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub quantity: Option<Decimal>,
    #[serde(
        default,
        alias = "unit_cost",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub unit_price: Option<Decimal>,
    #[serde(
        default,
        alias = "total",
        alias = "grand_total",
        alias = "amount",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub line_total: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub tax_amount: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub tax_rate: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visit_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<BatchInvoiceLinePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Value>,
}

/// Canonical payload for [`ProposalKind::BatchInvoices`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchInvoicesPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(
        default,
        alias = "invoice_date",
        alias = "date",
        skip_serializing_if = "Option::is_none"
    )]
    pub billing_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visit_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customer_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tax_zone_rates: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invoices: Vec<BatchInvoiceItemPayload>,
}

/// Component consumption line inside [`BuildPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildComponentPayload {
    #[serde(alias = "item_id", alias = "component_item_id")]
    pub part_id: String,
    #[serde(
        default,
        alias = "qty_per",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub qty_per_unit: Option<Decimal>,
    #[serde(
        default,
        alias = "qty",
        alias = "total_qty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub quantity: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub gross_required: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub scrap_pct: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
}

impl BuildComponentPayload {
    /// Resolves effective per-unit component quantity for `units` finished goods.
    pub fn resolved_qty_per_unit(&self, units: Decimal) -> ErpResult<Decimal> {
        if units <= Decimal::ZERO {
            return Err(ErpError::Validation("build units must be positive".into()));
        }
        if let Some(gross) = self.gross_required
            && gross > Decimal::ZERO
        {
            return Ok(gross / units);
        }
        if let Some(qpu) = self.qty_per_unit
            && qpu > Decimal::ZERO
        {
            let scrap = self.scrap_pct.unwrap_or(Decimal::ZERO);
            if scrap > Decimal::ZERO {
                return Ok(qpu * (Decimal::ONE + scrap / Decimal::from(100)));
            }
            return Ok(qpu);
        }
        if let Some(total_q) = self.quantity
            && total_q > Decimal::ZERO
        {
            return Ok(total_q / units);
        }
        Err(ErpError::Validation(format!(
            "build component '{}' requires positive qty_per_unit, gross_required, or quantity",
            self.part_id
        )))
    }
}

/// Optional nested conversion-cost structure inside [`BuildPayload`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BuildConversionCostsPayload {
    #[serde(
        default,
        alias = "labor",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub labor_cost: Option<Decimal>,
    #[serde(
        default,
        alias = "overhead",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub overhead_cost: Option<Decimal>,
    #[serde(
        default,
        alias = "outside_process",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub outside_process_cost: Option<Decimal>,
}

/// Canonical payload for [`ProposalKind::Build`] (`"build"` / `"operations.bom_build"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildPayload {
    #[serde(
        default,
        alias = "build_id",
        alias = "wo_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub work_order_id: Option<String>,
    #[serde(
        alias = "finished_item_id",
        alias = "part_id",
        alias = "assembly_id",
        alias = "item_id"
    )]
    pub finished_part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, alias = "build_date", skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(
        alias = "quantity",
        alias = "qty",
        deserialize_with = "de_dec_flex",
        serialize_with = "ser_dec"
    )]
    pub units: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_lot: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub component_qty_per_unit: Option<Decimal>,
    #[serde(
        default,
        alias = "bom_lines",
        alias = "component_consumption",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub components: Vec<BuildComponentPayload>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub labor_cost: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub overhead_cost: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub outside_process_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_costs: Option<BuildConversionCostsPayload>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub scrap_qty: Option<Decimal>,
    #[serde(default, alias = "serial_numbers", skip_serializing_if = "Vec::is_empty")]
    pub serials: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Optional landed cost estimate embedded in [`PurchaseOrderPayload`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LandedCostEstimatePayload {
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub freight: Option<Decimal>,
    #[serde(
        default,
        alias = "tariff",
        alias = "tariff_duty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub duty: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub brokerage: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub insurance: Option<Decimal>,
    #[serde(default, alias = "allocation_method", skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Single line inside [`PurchaseOrderPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurchaseOrderLinePayload {
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(alias = "qty", deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub quantity: Decimal,
    #[serde(
        alias = "unit_cost",
        alias = "unit_price",
        deserialize_with = "de_dec_flex",
        serialize_with = "ser_dec"
    )]
    pub unit_cost_6dp: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(
        default,
        alias = "needed_by",
        alias = "expected_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_delivery: Option<String>,
    #[serde(default, alias = "wbs_id", skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_storage_location: Option<String>,
    #[serde(default)]
    pub require_mtr_cert: bool,
}

/// Canonical payload for [`ProposalKind::PurchaseOrder`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurchaseOrderPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_id: Option<String>,
    #[serde(alias = "vendor")]
    pub vendor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(default, alias = "plant_id", skip_serializing_if = "Option::is_none")]
    pub plant: Option<String>,
    #[serde(default, alias = "order_date", skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(
        default,
        alias = "needed_by",
        alias = "expected_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_currency: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub fx_rate_to_functional: Option<Decimal>,
    #[serde(default)]
    pub is_subcontract: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_wo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_cost_estimate: Option<LandedCostEstimatePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<PurchaseOrderLinePayload>,
    // Legacy single-line fallback fields
    #[serde(default, alias = "item_id", skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        alias = "qty",
        alias = "total_qty",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub quantity: Option<Decimal>,
    #[serde(
        default,
        alias = "unit_cost",
        alias = "unit_price",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub unit_cost_6dp: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, alias = "wbs_id", skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
}

/// Canonical payload for [`ProposalKind::StockTransfer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StockTransferPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sto_id: Option<String>,
    #[serde(default, alias = "source_company", skip_serializing_if = "Option::is_none")]
    pub from_company: Option<String>,
    #[serde(alias = "source_plant")]
    pub from_plant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_storage_location: Option<String>,
    #[serde(default, alias = "target_company", skip_serializing_if = "Option::is_none")]
    pub to_company: Option<String>,
    #[serde(default, alias = "target_plant", skip_serializing_if = "Option::is_none")]
    pub to_plant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_storage_location: Option<String>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(alias = "qty", deserialize_with = "de_dec_flex", serialize_with = "ser_dec")]
    pub quantity: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
}

/// Canonical payload for [`ProposalKind::BomSubstitute`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BomSubstitutePayload {
    #[serde(alias = "parent_item_id")]
    pub parent_part_id: String,
    #[serde(alias = "replaces_part_id")]
    pub original_part_id: String,
    #[serde(alias = "new_part_id")]
    pub substitute_part_id: String,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub qty_per: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_min_gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_interference_mm3: Option<f64>,
}

/// Canonical payload for [`ProposalKind::InvoiceThreeWayBlock`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceThreeWayBlockPayload {
    pub invoice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_block_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_discrepancies: Vec<Value>,
}

/// Canonical payload for [`ProposalKind::SapRepair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SapRepairPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, alias = "repair_kind", skip_serializing_if = "Option::is_none")]
    pub anomaly_code: Option<String>,
    #[serde(default, alias = "record_id", skip_serializing_if = "Option::is_none")]
    pub record_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_part: Option<String>,
    #[serde(default, alias = "to_uom", alias = "target_uom", skip_serializing_if = "Option::is_none")]
    pub standardized_uom: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_child: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b1_po_doc_num: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_unit_price: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub legs: Vec<Value>,
}

/// Single BOM mutation inside [`EcoProposalPayload`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcoBomChangePayload {
    /// `"add"`, `"remove"`, `"replace"`, or `"update_qty"`.
    pub action: String,
    #[serde(alias = "part_id", alias = "component_item_id")]
    pub component_part_id: String,
    #[serde(default, alias = "new_part_id", skip_serializing_if = "Option::is_none")]
    pub replacement_part_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub old_qty: Option<Decimal>,
    #[serde(
        default,
        alias = "qty_per",
        alias = "quantity",
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_qty: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

/// Canonical payload for [`ProposalKind::EcoProposal`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcoProposalPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_id: Option<String>,
    #[serde(default, alias = "affected_part_id", skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    #[serde(default, alias = "from_rev", skip_serializing_if = "Option::is_none")]
    pub from_revision: Option<String>,
    #[serde(default, alias = "to_rev", skip_serializing_if = "Option::is_none")]
    pub to_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(
        default,
        alias = "description",
        alias = "change_summary",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_digest: Option<String>,
    #[serde(default, alias = "changes", skip_serializing_if = "Vec::is_empty")]
    pub bom_changes: Vec<EcoBomChangePayload>,
    #[serde(default)]
    pub place_mes_hold: bool,
}

/// Canonical payload for [`ProposalKind::ReschedulePo`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReschedulePoPayload {
    pub po_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_no: Option<u32>,
    #[serde(alias = "target_date")]
    pub new_expected_delivery: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_expected_delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Canonical payload for [`ProposalKind::CancelPo`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelPoPayload {
    pub po_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Canonical payload for [`ProposalKind::RescheduleWo`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RescheduleWoPayload {
    pub work_order_id: String,
    pub new_planned_start: String,
    #[serde(alias = "target_date")]
    pub new_planned_due: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_planned_due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Canonical payload for [`ProposalKind::CreditRelease`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditReleasePayload {
    #[serde(alias = "so_id", alias = "order_id")]
    pub sales_order_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub approved_credit_override: Option<Decimal>,
    #[serde(default)]
    pub clear_customer_credit_hold: bool,
}

/// Canonical payload for [`ProposalKind::BlockRelease`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockReleasePayload {
    #[serde(alias = "so_id", alias = "order_id")]
    pub sales_order_id: String,
    /// `"delivery"`, `"billing"`, or `"both"` (optional when explicit booleans are set).
    #[serde(default, alias = "block_type", skip_serializing_if = "Option::is_none")]
    pub block_kind: Option<String>,
    #[serde(default)]
    pub clear_delivery_block: bool,
    #[serde(default)]
    pub clear_billing_block: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
}

/// Canonical payload for [`ProposalKind::PricingApproval`] (margin-floor override staged from `V.02`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricingApprovalPayload {
    #[serde(alias = "so_id", alias = "order_id")]
    pub sales_order_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub approved_unit_price: Option<Decimal>,
    #[serde(
        default,
        deserialize_with = "de_opt_dec_flex",
        serialize_with = "ser_opt_dec",
        skip_serializing_if = "Option::is_none"
    )]
    pub approved_margin_pct: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
}

/// Canonical strongly-typed payload union shared across `ProposalBus`, `/api/v2/proposals/*`,
/// and MCP `propose_*` tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "proposal_kind", rename_all = "snake_case")]
pub enum ProposalPayload {
    Journal(JournalPayload),
    BankCategorizations(BankCategorizationsPayload),
    VendorBill(VendorBillPayload),
    Quote(QuotePayload),
    BatchInvoices(BatchInvoicesPayload),
    Build(BuildPayload),
    PurchaseOrder(PurchaseOrderPayload),
    StockTransfer(StockTransferPayload),
    BomSubstitute(BomSubstitutePayload),
    InvoiceThreeWayBlock(InvoiceThreeWayBlockPayload),
    SapRepair(SapRepairPayload),
    EcoProposal(EcoProposalPayload),
    ReschedulePo(ReschedulePoPayload),
    CancelPo(CancelPoPayload),
    RescheduleWo(RescheduleWoPayload),
    CreditRelease(CreditReleasePayload),
    BlockRelease(BlockReleasePayload),
    PricingApproval(PricingApprovalPayload),
}

impl ProposalPayload {
    pub const fn kind(&self) -> ProposalKind {
        match self {
            Self::Journal(_) => ProposalKind::Journal,
            Self::BankCategorizations(_) => ProposalKind::BankCategorizations,
            Self::VendorBill(_) => ProposalKind::VendorBill,
            Self::Quote(_) => ProposalKind::Quote,
            Self::BatchInvoices(_) => ProposalKind::BatchInvoices,
            Self::Build(_) => ProposalKind::Build,
            Self::PurchaseOrder(_) => ProposalKind::PurchaseOrder,
            Self::StockTransfer(_) => ProposalKind::StockTransfer,
            Self::BomSubstitute(_) => ProposalKind::BomSubstitute,
            Self::InvoiceThreeWayBlock(_) => ProposalKind::InvoiceThreeWayBlock,
            Self::SapRepair(_) => ProposalKind::SapRepair,
            Self::EcoProposal(_) => ProposalKind::EcoProposal,
            Self::ReschedulePo(_) => ProposalKind::ReschedulePo,
            Self::CancelPo(_) => ProposalKind::CancelPo,
            Self::RescheduleWo(_) => ProposalKind::RescheduleWo,
            Self::CreditRelease(_) => ProposalKind::CreditRelease,
            Self::BlockRelease(_) => ProposalKind::BlockRelease,
            Self::PricingApproval(_) => ProposalKind::PricingApproval,
        }
    }

    /// Serializes the inner canonical payload object (without the outer discriminator tag) for
    /// embedding in [`StageProposalRequest::payload`].
    pub fn to_payload_value(&self) -> ErpResult<Value> {
        let v = match self {
            Self::Journal(p) => serde_json::to_value(p)?,
            Self::BankCategorizations(p) => serde_json::to_value(p)?,
            Self::VendorBill(p) => serde_json::to_value(p)?,
            Self::Quote(p) => serde_json::to_value(p)?,
            Self::BatchInvoices(p) => serde_json::to_value(p)?,
            Self::Build(p) => serde_json::to_value(p)?,
            Self::PurchaseOrder(p) => serde_json::to_value(p)?,
            Self::StockTransfer(p) => serde_json::to_value(p)?,
            Self::BomSubstitute(p) => serde_json::to_value(p)?,
            Self::InvoiceThreeWayBlock(p) => serde_json::to_value(p)?,
            Self::SapRepair(p) => serde_json::to_value(p)?,
            Self::EcoProposal(p) => serde_json::to_value(p)?,
            Self::ReschedulePo(p) => serde_json::to_value(p)?,
            Self::CancelPo(p) => serde_json::to_value(p)?,
            Self::RescheduleWo(p) => serde_json::to_value(p)?,
            Self::CreditRelease(p) => serde_json::to_value(p)?,
            Self::BlockRelease(p) => serde_json::to_value(p)?,
            Self::PricingApproval(p) => serde_json::to_value(p)?,
        };
        Ok(v)
    }

    /// Deserializes a raw JSON payload according to `kind` with full backwards-compatible aliases.
    pub fn parse_for_kind(kind: ProposalKind, value: &Value) -> ErpResult<Self> {
        let map_err = |e: serde_json::Error| {
            ErpError::Validation(format!("invalid {} proposal payload: {e}", kind.as_str()))
        };
        match kind {
            ProposalKind::Journal => Ok(Self::Journal(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::BankCategorizations => Ok(Self::BankCategorizations(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::VendorBill => Ok(Self::VendorBill(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::Quote => Ok(Self::Quote(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::BatchInvoices => Ok(Self::BatchInvoices(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::Build => Ok(Self::Build(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::PurchaseOrder => Ok(Self::PurchaseOrder(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::StockTransfer => Ok(Self::StockTransfer(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::BomSubstitute => Ok(Self::BomSubstitute(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::InvoiceThreeWayBlock => Ok(Self::InvoiceThreeWayBlock(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::SapRepair => Ok(Self::SapRepair(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::EcoProposal => Ok(Self::EcoProposal(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::ReschedulePo => Ok(Self::ReschedulePo(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::CancelPo => Ok(Self::CancelPo(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::RescheduleWo => Ok(Self::RescheduleWo(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::CreditRelease => Ok(Self::CreditRelease(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::BlockRelease => Ok(Self::BlockRelease(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
            ProposalKind::PricingApproval => Ok(Self::PricingApproval(
                serde_json::from_value(value.clone()).map_err(map_err)?,
            )),
        }
    }
}

/// Request passed to [`ProposalBus::propose`] / [`ProposalBus::propose_idempotent`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageProposalRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub area: WorkspaceArea,
    pub kind: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub title: String,
    pub summary: String,
    pub source: ProposalSource,
    #[serde(default)]
    pub required_roles: Vec<Role>,
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_slug: Option<String>,
}

/// Optional live tenant state supplied into [`verify_proposal`] for deterministic pre-flight checks.
#[derive(Default)]
pub struct VerificationContext<'a> {
    /// Active Chart of Accounts codes in the target tenant/company.
    pub valid_accounts: Option<BTreeSet<String>>,
    /// Active company codes in the target tenant.
    pub valid_companies: Option<BTreeSet<String>>,
    /// Active plants indexed by company code (`company -> {plant_id}`).
    pub valid_plants: Option<BTreeMap<String, BTreeSet<String>>>,
    /// Optional 3D assembly [`Scene`] for real `bomcad-fit` verification (`bom_substitute` / `eco_proposal`).
    pub fit_scene: Option<&'a Scene>,
    /// Mating fit specs measured against `fit_scene` via real `bomcad-fit`.
    pub fit_specs: Vec<SubstituteFitSpec>,
    /// Optional custom `bomcad-fit` options.
    pub fit_options: Option<FitOptions>,
    /// Optional live [`EventStore`] for open-period checks and unrestricted stock checks.
    pub store: Option<&'a dyn EventStore>,
    /// Additional deterministic checks pre-computed by callers (e.g. `bomcad-compare` diff in server).
    pub extra_checks: Vec<VerificationCheck>,
    /// Additional structured verification evidence fields merged into `verification.evidence`.
    pub extra_evidence: BTreeMap<String, Value>,
}

impl<'a> VerificationContext<'a> {
    /// Hydrates live Chart of Accounts, registered companies, and company -> plant scope maps
    /// from `TenantDb` + `MasterStore` for deterministic pre-flight proposal verification.
    pub fn from_tenant_db(db: &'a TenantDb, company: &CompanyCode) -> ErpResult<Self> {
        let valid_accounts: BTreeSet<String> = db.with_reader(|conn| {
            let accts = MasterStore::list_accounts(conn, company.as_str(), false)?;
            Ok(accts
                .into_iter()
                .filter(|a| a.is_active)
                .map(|a| a.code.as_str().to_string())
                .collect())
        })?;

        let valid_companies: BTreeSet<String> = db.with_reader(|conn| {
            let page = MasterStore::list::<CompanyRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page
                .items
                .into_iter()
                .map(|c| c.data.company_code.as_str().to_string())
                .collect())
        })?;

        let valid_plants: BTreeMap<String, BTreeSet<String>> = db.with_reader(|conn| {
            let mut page = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            )?;
            page.items
                .sort_by(|a, b| a.data.plant_id.as_str().cmp(b.data.plant_id.as_str()));
            let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for item in page.items {
                map.entry(item.data.company.as_str().to_string())
                    .or_default()
                    .insert(item.data.plant_id.as_str().to_string());
            }
            Ok(map)
        })?;

        Ok(Self {
            valid_accounts: (!valid_accounts.is_empty()).then_some(valid_accounts),
            valid_companies: (!valid_companies.is_empty()).then_some(valid_companies),
            valid_plants: (!valid_plants.is_empty()).then_some(valid_plants),
            store: Some(db),
            ..Default::default()
        })
    }
}

/// Executes an explicit `books.*` command directly against an already-open [`BooksWorkspace`]
/// (including single-DB `TenantDb`-mounted workspaces via [`BooksWorkspace::open_on_tenant_db`]
/// with ZERO shadow `books_vaults/<co>/server.sqlite`), rejecting host-path vault operations.
pub fn execute_books_op_on_workspace(
    ws: &BooksWorkspace,
    op: &str,
    mut params: Value,
) -> ErpResult<Value> {
    let op = op.trim();
    if !op.starts_with("books.") {
        return Err(ErpError::Validation(format!(
            "invalid Books op '{op}'; must start with 'books.'"
        )));
    }
    if matches!(
        op,
        "books.vault.create" | "books.vault.export" | "books.vault.restore"
    ) {
        return Err(ErpError::Validation(format!(
            "books_op '{op}' is not permitted inside tenant proposal execution"
        )));
    }
    if let Some(obj) = params.as_object_mut() {
        obj.remove("vault_path");
    }
    dispatch_json_with_workspace(ws, op, params)
}

/// Executes an explicit `books.*` command embedded in a Books [`ProposalRecord`] strictly inside
/// `vault_root` with verified human [`ActionSignOff`], rejecting host-path vault operations.
pub fn execute_books_op_in_vault(
    vault_root: &std::path::Path,
    op_name: &str,
    mut params: Value,
    sign_off: ActionSignOff,
) -> ErpResult<Value> {
    let ws = BooksWorkspace::open(vault_root)?;
    if let Some(obj) = params.as_object_mut() {
        obj.insert(
            "sign_off".to_string(),
            serde_json::to_value(sign_off).unwrap_or(Value::Null),
        );
    }
    if is_read_only_books_op(op_name) {
        execute_books_op_on_workspace(&ws, op_name, params)
    } else {
        ws.transact(|ws| execute_books_op_on_workspace(ws, op_name, params))
    }
}

/// Status counts for a set of proposals visible to an actor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalBusSummary {
    pub total: usize,
    pub draft: usize,
    pub verified: usize,
    pub pending_approval: usize,
    pub approved: usize,
    pub rejected: usize,
    pub executed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BusDecisionEventPayload {
    proposal_id: String,
    status: ProposalStatus,
    decided_by: String,
    decided_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BusExecutionClaimedPayload {
    proposal_id: String,
    claimed_by: String,
    claimed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BusExecutionFailedPayload {
    proposal_id: String,
    failed_by: String,
    failed_at: DateTime<Utc>,
    error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BusExecutedEventPayload {
    proposal_id: String,
    status: ProposalStatus,
    executed_by: String,
    executed_at: DateTime<Utc>,
    execution_result: Value,
}

/// Builds a canonical clickable [`DeepLink`] for a proposal so external agent harnesses can hand
/// the exact review view directly to the human.
pub fn build_proposal_deep_link(
    area: WorkspaceArea,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    proposal_id: &str,
    kind: &str,
    tenant_slug: Option<&str>,
) -> DeepLink {
    let mut params = BTreeMap::new();
    params.insert("kind".to_string(), kind.to_string());
    if let Some(pl) = plant {
        params.insert("plant".to_string(), pl.as_str().to_string());
    }
    if let Some(slug) = tenant_slug.map(str::trim).filter(|s| !s.is_empty()) {
        params.insert("tenant".to_string(), slug.to_string());
    }
    DeepLink::new(area, company.as_str(), format!("/proposals/{proposal_id}"), params)
}

/// Runs all deterministic Rust verification gates for `req` BEFORE it can enter `PendingApproval`.
pub fn verify_proposal(
    req: &StageProposalRequest,
    actor: &Actor,
    ctx: &VerificationContext<'_>,
) -> ProposalVerification {
    let mut checks: Vec<VerificationCheck> = Vec::new();
    let mut evidence = serde_json::Map::new();

    // 1. Title check (emitted only on failure so passing reviews surface domain checks).
    if req.title.trim().is_empty() {
        checks.push(
            VerificationCheck::fail("title_non_empty", "Proposal title must not be empty")
                .with_code("PROP-TITLE-001"),
        );
    }

    // 2. Company & plant scope check (emitted only on failure).
    let actor_scope_ok = actor.can_access_scope(&req.company, req.plant.as_ref());
    if !actor_scope_ok {
        checks.push(
            VerificationCheck::fail(
                "company_plant_scope",
                match req.plant.as_ref() {
                    Some(plant) => format!("You do not have access to plant {plant} in {}.", req.company),
                    None => format!("You do not have access to company {}.", req.company),
                },
            )
            .with_code("RBAC-SCOPE-001"),
        );
    } else {
        if let Some(valid_cos) = &ctx.valid_companies
            && !valid_cos.is_empty()
            && !valid_cos.contains(req.company.as_str())
        {
            checks.push(
                VerificationCheck::fail(
                    "company_exists",
                    format!("Company '{}' does not exist in tenant master data", req.company),
                )
                .with_code("SCOPE-CO-001"),
            );
        }
        if let (Some(valid_plants), Some(plant)) = (&ctx.valid_plants, &req.plant)
            && let Some(co_plants) = valid_plants.get(req.company.as_str())
            && !co_plants.is_empty()
            && !co_plants.contains(plant.as_str())
        {
            checks.push(
                VerificationCheck::fail(
                    "plant_belongs_to_company",
                    format!(
                        "Plant '{}' is not registered under company '{}'",
                        plant, req.company
                    ),
                )
                .with_code("SCOPE-PL-001"),
            );
        }
    }

    // 3. Kind + area alignment check (emitted only on failure).
    let parsed_kind = ProposalKind::parse(&req.kind);
    match parsed_kind {
        None => {
            checks.push(
                VerificationCheck::fail(
                    "proposal_kind_valid",
                    format!("Unsupported proposal kind '{}'", req.kind),
                )
                .with_code("PROP-KIND-001"),
            );
        }
        Some(kind) if !kind.accepts_area(req.area) => {
            checks.push(
                VerificationCheck::fail(
                    "area_kind_alignment",
                    format!(
                        "Proposal kind '{}' belongs to area '{}', not '{}'",
                        kind.as_str(),
                        kind.area(),
                        req.area
                    ),
                )
                .with_code("PROP-AREA-001"),
            );
        }
        Some(kind) => {
            evidence.insert("canonical_kind".to_string(), Value::String(kind.as_str().to_string()));
            verify_kind_payload(kind, req, actor, ctx, &mut checks, &mut evidence);
        }
    }

    let proposed_by_label = get_opt_str(&req.payload, &["proposed_by_label"])
        .map(ToOwned::to_owned)
        .or_else(|| {
            let name = actor.display_name.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .unwrap_or_else(|| actor.id.clone());
    let source_label = get_opt_str(&req.payload, &["source_label"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| match req.source {
            ProposalSource::Human => "Manual entry".to_string(),
            ProposalSource::DeterministicAnalyzer => "Automated check".to_string(),
            ProposalSource::ExternalAgent => "External tool".to_string(),
        });
    evidence.insert(
        "proposed_by_label".to_string(),
        Value::String(proposed_by_label),
    );
    evidence.insert("source_label".to_string(), Value::String(source_label));

    for extra in &ctx.extra_checks {
        checks.push(extra.clone());
    }
    for (k, v) in &ctx.extra_evidence {
        evidence.insert(k.clone(), v.clone());
    }

    let passed_count = checks.iter().filter(|c| c.passed).count();
    let failed_count = checks.len() - passed_count;
    let diff_summary = if failed_count == 0 {
        format!(
            "Verified {passed_count}/{} deterministic checks for {} ({}/{})",
            checks.len(),
            req.kind,
            req.area,
            req.company
        )
    } else {
        let first_fail = checks
            .iter()
            .find(|c| !c.passed)
            .map(|c| c.message.as_str())
            .unwrap_or("verification failed");
        format!(
            "Blocked: {failed_count}/{} deterministic check(s) failed — {first_fail}",
            checks.len()
        )
    };

    ProposalVerification::from_checks(checks, diff_summary, Value::Object(evidence))
}

fn verify_kind_payload(
    kind: ProposalKind,
    req: &StageProposalRequest,
    actor: &Actor,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    match kind {
        ProposalKind::Journal => verify_journal_payload(req, ctx, checks, evidence),
        ProposalKind::BankCategorizations => {
            verify_bank_categorizations_payload(req, ctx, checks, evidence)
        }
        ProposalKind::VendorBill => verify_vendor_bill_payload(req, ctx, checks, evidence),
        ProposalKind::Quote => verify_quote_payload(req, checks, evidence),
        ProposalKind::BatchInvoices => verify_batch_invoices_payload(req, ctx, checks, evidence),
        ProposalKind::Build => verify_build_payload(req, checks, evidence),
        ProposalKind::PurchaseOrder => verify_purchase_order_payload(req, checks, evidence),
        ProposalKind::StockTransfer => verify_stock_transfer_payload(req, actor, ctx, checks, evidence),
        ProposalKind::BomSubstitute => verify_bom_substitute_payload(req, ctx, checks, evidence),
        ProposalKind::InvoiceThreeWayBlock => {
            verify_invoice_block_payload(req, checks, evidence)
        }
        ProposalKind::SapRepair => verify_sap_repair_payload(req, checks, evidence),
        ProposalKind::EcoProposal => verify_eco_proposal_payload(req, ctx, checks, evidence),
        ProposalKind::ReschedulePo => verify_reschedule_po_payload(req, checks, evidence),
        ProposalKind::CancelPo => verify_cancel_po_payload(req, checks, evidence),
        ProposalKind::RescheduleWo => verify_reschedule_wo_payload(req, checks, evidence),
        ProposalKind::CreditRelease => verify_credit_release_payload(req, checks, evidence),
        ProposalKind::BlockRelease => verify_block_release_payload(req, checks, evidence),
        ProposalKind::PricingApproval => verify_pricing_approval_payload(req, checks, evidence),
    }
}

fn parse_dec_value(val: &Value) -> Option<Decimal> {
    match val {
        Value::String(s) => s.trim().parse::<Decimal>().ok(),
        Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
        _ => None,
    }
}

fn get_opt_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str).map(str::trim)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn get_opt_dec(obj: &Value, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        if let Some(v) = obj.get(*k)
            && let Some(d) = parse_dec_value(v)
        {
            return Some(d);
        }
    }
    None
}

fn check_coa_accounts(
    codes: &BTreeSet<String>,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
) {
    let Some(valid_accts) = &ctx.valid_accounts else {
        return;
    };
    if valid_accts.is_empty() || codes.is_empty() {
        return;
    }
    let missing: Vec<&str> = codes
        .iter()
        .filter(|c| !valid_accts.contains(c.as_str()))
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        checks.push(
            VerificationCheck::pass(
                "coa_accounts_exist",
                format!("All {} account code(s) exist in active Chart of Accounts", codes.len()),
            )
            .with_code("COA-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "coa_accounts_exist",
                format!(
                    "Unknown account code(s) not in active Chart of Accounts: {}",
                    missing.join(", ")
                ),
            )
            .with_code("COA-001"),
        );
    }
}

fn verify_journal_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let Some(lines) = p.get("lines").and_then(Value::as_array) else {
        checks.push(
            VerificationCheck::fail("journal_lines_present", "Journal payload must contain a 'lines' array")
                .with_code("GL-LINES-001"),
        );
        return;
    };
    if lines.len() < 2 {
        checks.push(
            VerificationCheck::fail(
                "journal_lines_minimum",
                format!("Journal entry must have at least 2 lines, got {}", lines.len()),
            )
            .with_code("GL-LINES-002"),
        );
        return;
    }

    let mut total_dr = Decimal::ZERO;
    let mut total_cr = Decimal::ZERO;
    let mut accounts_used = BTreeSet::new();
    let mut line_errors = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let acct = get_opt_str(line, &["account", "account_code"]);
        match acct {
            Some(code) => {
                accounts_used.insert(code.to_string());
            }
            None => line_errors.push(format!("line {line_no}: missing account code")),
        }
        let dr = get_opt_dec(line, &["debit"]).unwrap_or(Decimal::ZERO);
        let cr = get_opt_dec(line, &["credit"]).unwrap_or(Decimal::ZERO);
        if dr < Decimal::ZERO || cr < Decimal::ZERO {
            line_errors.push(format!("line {line_no}: debit/credit cannot be negative"));
            continue;
        }
        if dr > Decimal::ZERO && cr > Decimal::ZERO {
            line_errors.push(format!("line {line_no}: cannot have both debit and credit > 0"));
            continue;
        }
        if dr == Decimal::ZERO && cr == Decimal::ZERO {
            line_errors.push(format!("line {line_no}: either debit or credit must be positive"));
            continue;
        }
        match total_dr.checked_add(dr) {
            Some(v) => total_dr = v,
            None => line_errors.push(format!("line {line_no}: debit total overflow")),
        }
        match total_cr.checked_add(cr) {
            Some(v) => total_cr = v,
            None => line_errors.push(format!("line {line_no}: credit total overflow")),
        }
    }

    if !line_errors.is_empty() {
        checks.push(
            VerificationCheck::fail("journal_lines_valid", line_errors.join("; "))
                .with_code("GL-LINE-003"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "journal_lines_valid",
                format!("All {} journal lines have valid accounts and positive amounts", lines.len()),
            )
            .with_code("GL-LINE-003"),
        );
    }

    evidence.insert("total_debit".to_string(), Value::String(total_dr.to_string()));
    evidence.insert("total_credit".to_string(), Value::String(total_cr.to_string()));
    evidence.insert("line_count".to_string(), json!(lines.len()));

    if total_dr == total_cr && total_dr > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "balanced_journal",
                format!("Debits equal credits ({total_dr})"),
            )
            .with_code("GL-BAL-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "balanced_journal",
                format!("Unbalanced journal: debit {total_dr} != credit {total_cr}"),
            )
            .with_code("GL-BAL-001"),
        );
    }

    check_coa_accounts(&accounts_used, ctx, checks);

    let period_13 = p
        .get("period_13")
        .or_else(|| p.get("period_13_adjustment"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    evidence.insert("period_13".to_string(), json!(period_13));

    if let Some(date_str) = get_opt_str(p, &["posting_date", "date"]) {
        match NaiveDate::parse_from_str(date_str, "%Y-%m-%d") {
            Ok(dt) => {
                if let Some(store) = ctx.store {
                    let period = if period_13 {
                        FiscalPeriod::new(dt.year(), 13).unwrap_or_else(|_| FiscalPeriod::from_date(dt))
                    } else {
                        FiscalPeriod::from_date(dt)
                    };
                    let fe = FinanceEngine::new("proposal-verifier");
                    match fe.period_status(store, &req.company, period) {
                        Ok(PeriodStatus::Closed) => {
                            checks.push(
                                VerificationCheck::fail(
                                    "fiscal_period_open",
                                    format!("Fiscal period {} is closed", period.key()),
                                )
                                .with_code("GL-PER-001"),
                            );
                        }
                        Ok(_) => {
                            checks.push(
                                VerificationCheck::pass(
                                    "fiscal_period_open",
                                    format!("Fiscal period {} is open", period.key()),
                                )
                                .with_code("GL-PER-001"),
                            );
                        }
                        Err(e) => {
                            checks.push(
                                VerificationCheck::fail(
                                    "fiscal_period_open",
                                    format!("Failed to check period status: {e}"),
                                )
                                .with_code("GL-PER-002"),
                            );
                        }
                    }
                }
            }
            Err(_) => {
                checks.push(
                    VerificationCheck::fail(
                        "posting_date_valid",
                        format!("Invalid posting_date '{date_str}'; expected YYYY-MM-DD"),
                    )
                    .with_code("GL-DATE-001"),
                );
            }
        }
    }
}

fn verify_bank_categorizations_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let items = p
        .get("categorizations")
        .or_else(|| p.get("lines"))
        .or_else(|| p.get("items"))
        .and_then(Value::as_array);

    let Some(items) = items else {
        checks.push(
            VerificationCheck::fail(
                "categorizations_present",
                "Bank categorizations payload must include a non-empty 'items' or 'categorizations' array",
            )
            .with_code("BANK-CAT-001"),
        );
        return;
    };
    if items.is_empty() {
        checks.push(
            VerificationCheck::fail(
                "categorizations_non_empty",
                "Bank categorizations batch cannot be empty",
            )
            .with_code("BANK-CAT-002"),
        );
        return;
    }

    let mut accounts_used = BTreeSet::new();
    let bank_acct = get_opt_str(p, &["account_code", "bank_account_code", "bank_account"]);
    if let Some(ba) = bank_acct {
        accounts_used.insert(ba.to_string());
        evidence.insert("account_code".to_string(), Value::String(ba.to_string()));
    }
    let mut seen_lines = BTreeSet::new();
    let mut errors = Vec::new();
    let mut total_abs = Decimal::ZERO;
    let mut split_count = 0usize;

    for (idx, item) in items.iter().enumerate() {
        let row = idx + 1;
        match get_opt_str(item, &["line_id", "statement_line_id"]) {
            Some(lid) => {
                if !seen_lines.insert(lid.to_string()) {
                    errors.push(format!("row {row}: duplicate statement line_id '{lid}'"));
                }
            }
            None => errors.push(format!("row {row}: missing line_id")),
        }

        let splits = item.get("splits").and_then(Value::as_array);
        let single_acct = get_opt_str(
            item,
            &["account_code", "offset_account", "category_account", "account"],
        );

        if let Some(split_arr) = splits
            && !split_arr.is_empty()
        {
            split_count += 1;
            let mut split_sum = Decimal::ZERO;
            for (si, sp) in split_arr.iter().enumerate() {
                let s_no = si + 1;
                match get_opt_str(
                    sp,
                    &["account", "account_code", "category_account", "offset_account"],
                ) {
                    Some(sacct) => {
                        if bank_acct == Some(sacct) {
                            errors.push(format!(
                                "row {row} split {s_no}: split account '{sacct}' cannot equal bank account"
                            ));
                        }
                        accounts_used.insert(sacct.to_string());
                    }
                    None => errors.push(format!("row {row} split {s_no}: missing split account")),
                }
                match get_opt_dec(sp, &["amount"]) {
                    Some(samt) if !samt.is_zero() => {
                        split_sum = split_sum.saturating_add(samt);
                    }
                    _ => errors.push(format!("row {row} split {s_no}: amount must be non-zero")),
                }
            }
            let expected_amt = get_opt_dec(item, &["amount", "expected_amount", "split_total"]);
            if let Some(exp) = expected_amt
                && !exp.is_zero()
                && round_ccy_2(split_sum.abs()) != round_ccy_2(exp.abs())
            {
                errors.push(format!(
                    "row {row}: split sum ({split_sum}) does not equal expected amount ({exp})"
                ));
            }
            total_abs = total_abs.saturating_add(split_sum.abs());
        } else {
            match single_acct {
                Some(acct) => {
                    if bank_acct == Some(acct) {
                        errors.push(format!(
                            "row {row}: offset account '{acct}' cannot equal bank account"
                        ));
                    }
                    accounts_used.insert(acct.to_string());
                }
                None => errors.push(format!(
                    "row {row}: missing category account_code / offset_account or splits"
                )),
            }
            if let Some(amt) = get_opt_dec(item, &["amount", "expected_amount"]) {
                if amt.is_zero() {
                    errors.push(format!("row {row}: amount must be non-zero"));
                } else {
                    total_abs = total_abs.saturating_add(amt.abs());
                }
            }
        }
    }

    evidence.insert("batch_count".to_string(), json!(items.len()));
    evidence.insert("split_count".to_string(), json!(split_count));
    evidence.insert("total_abs_amount".to_string(), Value::String(total_abs.to_string()));

    if errors.is_empty() {
        checks.push(
            VerificationCheck::pass(
                "categorization_rows_valid",
                format!(
                    "Verified {} unique bank categorization rows ({split_count} split)",
                    items.len()
                ),
            )
            .with_code("BANK-CAT-003"),
        );
    } else {
        checks.push(
            VerificationCheck::fail("categorization_rows_valid", errors.join("; "))
                .with_code("BANK-CAT-003"),
        );
    }

    check_coa_accounts(&accounts_used, ctx, checks);
}

fn verify_vendor_bill_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    if get_opt_str(p, &["vendor_id", "vendor_name", "vendor"]).is_none() {
        checks.push(
            VerificationCheck::fail("vendor_present", "Vendor bill requires vendor_id or vendor_name")
                .with_code("BILL-VEND-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass("vendor_present", "Vendor identity present")
                .with_code("BILL-VEND-001"),
        );
    }

    let Some(lines) = p.get("lines").and_then(Value::as_array) else {
        checks.push(
            VerificationCheck::fail("bill_lines_present", "Vendor bill requires a 'lines' array")
                .with_code("BILL-LINES-001"),
        );
        return;
    };
    if lines.is_empty() {
        checks.push(
            VerificationCheck::fail("bill_lines_non_empty", "Vendor bill must contain at least 1 line")
                .with_code("BILL-LINES-002"),
        );
        return;
    }

    let mut total = Decimal::ZERO;
    let mut accounts_used = BTreeSet::new();
    let mut errors = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let ln = idx + 1;
        if let Some(acct) = get_opt_str(line, &["account_code", "expense_account", "account"]) {
            accounts_used.insert(acct.to_string());
        }
        // CRITICAL: `line_total` / `amount` is ALREADY the extended line total — NEVER multiply `qty * amount`!
        let explicit_total = get_opt_dec(line, &["line_total", "amount"]);
        let qty_opt = get_opt_dec(line, &["quantity", "qty"]);
        if let Some(q) = qty_opt
            && q <= Decimal::ZERO
        {
            errors.push(format!("line {ln}: quantity must be positive, got {q}"));
            continue;
        }
        if let Some(ext) = explicit_total {
            if ext == Decimal::ZERO {
                errors.push(format!("line {ln}: amount must be non-zero"));
                continue;
            }
            match total.checked_add(round_ccy_2(ext)) {
                Some(t) => total = t,
                None => errors.push(format!("line {ln}: bill total overflow")),
            }
        } else {
            let qty = qty_opt.unwrap_or(Decimal::ONE);
            match get_opt_dec(line, &["unit_cost", "unit_price"]) {
                Some(cost) if cost > Decimal::ZERO => match qty.checked_mul(cost) {
                    Some(ext) => match total.checked_add(round_ccy_2(ext)) {
                        Some(t) => total = t,
                        None => errors.push(format!("line {ln}: bill total overflow")),
                    },
                    None => errors.push(format!("line {ln}: qty * unit_cost overflow")),
                },
                Some(cost) => errors.push(format!("line {ln}: unit_cost must be positive, got {cost}")),
                None => errors.push(format!("line {ln}: missing positive line_total/amount or unit_cost")),
            }
        }
    }

    evidence.insert("computed_total".to_string(), Value::String(total.to_string()));
    evidence.insert("line_count".to_string(), json!(lines.len()));

    if errors.is_empty() && total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "positive_qty_and_cost",
                format!("All {} bill lines valid (total {total})", lines.len()),
            )
            .with_code("BILL-AMT-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "positive_qty_and_cost",
                if errors.is_empty() {
                    "Vendor bill total must be positive".to_string()
                } else {
                    errors.join("; ")
                },
            )
            .with_code("BILL-AMT-001"),
        );
    }

    check_coa_accounts(&accounts_used, ctx, checks);
}

fn verify_quote_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    if get_opt_str(p, &["customer_id", "customer_name", "customer"]).is_none() {
        checks.push(
            VerificationCheck::fail("customer_present", "Quote requires customer_id or customer_name")
                .with_code("QUOTE-CUST-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass("customer_present", "Customer identity present")
                .with_code("QUOTE-CUST-001"),
        );
    }

    let tiers_arr = p.get("tiers").and_then(Value::as_array);
    let lines_arr = p.get("lines").and_then(Value::as_array);
    let rows = match (tiers_arr, lines_arr) {
        (Some(t), _) if !t.is_empty() => t,
        (_, Some(l)) => l,
        (Some(t), None) => t,
        (None, None) => {
            checks.push(
                VerificationCheck::fail(
                    "quote_lines_present",
                    "Quote requires a non-empty 'lines' or 'tiers' array",
                )
                .with_code("QUOTE-LINES-001"),
            );
            return;
        }
    };
    if rows.is_empty() {
        checks.push(
            VerificationCheck::fail("quote_lines_non_empty", "Quote must have at least 1 line or tier")
                .with_code("QUOTE-LINES-002"),
        );
        return;
    }

    let mode_str = get_opt_str(p, &["mode"]).unwrap_or("").to_ascii_lowercase();
    let is_qty_breaks = matches!(mode_str.as_str(), "qty_breaks" | "quantity_breaks" | "tiers")
        || tiers_arr.is_some_and(|t| !t.is_empty())
        || (rows.len() > 1
            && rows
                .iter()
                .all(|r| get_opt_str(r, &["option_label", "tier_label"]).is_some()));

    let header_setup = get_opt_dec(p, &["setup_fee", "setup_nre_fee"]).unwrap_or(Decimal::ZERO);
    let mut errors = Vec::new();
    if header_setup < Decimal::ZERO {
        errors.push(format!("setup_fee cannot be negative, got {header_setup}"));
    }

    let mut standard_total = Decimal::ZERO;
    let mut option_totals: Vec<Value> = Vec::new();
    for (idx, line) in rows.iter().enumerate() {
        let ln = idx + 1;
        let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
        let price = get_opt_dec(line, &["unit_price", "unit_cost", "rate"]);
        let row_setup = get_opt_dec(line, &["setup_fee", "setup_nre_fee"]).unwrap_or(header_setup);
        if row_setup < Decimal::ZERO {
            errors.push(format!("line {ln}: setup_fee cannot be negative, got {row_setup}"));
        }
        if qty <= Decimal::ZERO {
            errors.push(format!("line {ln}: quantity must be positive, got {qty}"));
            continue;
        }
        match price {
            Some(pr) if pr > Decimal::ZERO => match qty.checked_mul(pr) {
                Some(ext) => {
                    let ext_r = round_ccy_2(ext);
                    if is_qty_breaks {
                        let tier_total = round_ccy_2(ext_r + row_setup);
                        let label = get_opt_str(line, &["option_label", "tier_label", "description"])
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| format!("Qty {}", qty.normalize()));
                        option_totals.push(json!({
                            "option_index": idx,
                            "option_label": label,
                            "quantity": qty.normalize().to_string(),
                            "unit_price": pr.normalize().to_string(),
                            "setup_fee": row_setup.normalize().to_string(),
                            "extended_total": ext_r.to_string(),
                            "tier_total": tier_total.to_string(),
                        }));
                    } else {
                        match standard_total.checked_add(ext_r) {
                            Some(t) => standard_total = t,
                            None => errors.push(format!("line {ln}: quote total overflow")),
                        }
                    }
                }
                None => errors.push(format!("line {ln}: qty * unit_price overflow")),
            },
            Some(pr) => errors.push(format!("line {ln}: unit_price must be positive, got {pr}")),
            None => errors.push(format!("line {ln}: missing unit_price")),
        }
    }

    evidence.insert(
        "mode".to_string(),
        Value::String(if is_qty_breaks { "qty_breaks" } else { "standard" }.to_string()),
    );
    evidence.insert("line_count".to_string(), json!(rows.len()));
    if is_qty_breaks {
        evidence.insert("option_totals".to_string(), Value::Array(option_totals.clone()));
    } else {
        let total_with_setup = round_ccy_2(standard_total + header_setup);
        evidence.insert("computed_total".to_string(), Value::String(total_with_setup.to_string()));
    }

    let ok_amt = if is_qty_breaks {
        errors.is_empty() && !option_totals.is_empty()
    } else {
        errors.is_empty() && (standard_total + header_setup) > Decimal::ZERO
    };

    if ok_amt {
        checks.push(
            VerificationCheck::pass(
                "positive_qty_and_price",
                if is_qty_breaks {
                    format!(
                        "Verified {} mutually exclusive quantity-break quote tier(s) (never summed)",
                        option_totals.len()
                    )
                } else {
                    format!(
                        "All {} quote lines have positive qty and unit price (total {})",
                        rows.len(),
                        round_ccy_2(standard_total + header_setup)
                    )
                },
            )
            .with_code("QUOTE-AMT-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail("positive_qty_and_price", errors.join("; "))
                .with_code("QUOTE-AMT-001"),
        );
    }
}

fn verify_batch_invoices_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    if let Some(d) = get_opt_str(p, &["billing_date", "invoice_date", "date"]) {
        if NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err() {
            checks.push(
                VerificationCheck::fail(
                    "billing_date_valid",
                    format!("Invalid billing_date '{d}'; expected YYYY-MM-DD"),
                )
                .with_code("INV-DATE-001"),
            );
        } else {
            evidence.insert("billing_date".to_string(), Value::String(d.to_string()));
        }
    }

    let mut accounts_used = BTreeSet::new();
    if let Some(invoices) = p.get("invoices").and_then(Value::as_array) {
        if invoices.is_empty() {
            checks.push(
                VerificationCheck::fail("batch_non_empty", "Batch invoices array cannot be empty")
                    .with_code("INV-BATCH-001"),
            );
            return;
        }
        let mut errors = Vec::new();
        let mut grand_total = Decimal::ZERO;
        for (idx, inv) in invoices.iter().enumerate() {
            let n = idx + 1;
            if get_opt_str(inv, &["customer_id", "customer_name"]).is_none() {
                errors.push(format!("invoice {n}: missing customer_id"));
            }
            if let Some(rev) = get_opt_str(inv, &["revenue_account"]) {
                accounts_used.insert(rev.to_string());
            }
            if let Some(lines) = inv.get("lines").and_then(Value::as_array)
                && !lines.is_empty()
            {
                for (li, line) in lines.iter().enumerate() {
                    if let Some(rev) = get_opt_str(line, &["revenue_account"]) {
                        accounts_used.insert(rev.to_string());
                    }
                    if let Some(lt) = get_opt_dec(line, &["line_total", "amount"]) {
                        if lt <= Decimal::ZERO {
                            errors.push(format!(
                                "invoice {n} line {}: line_total must be positive",
                                li + 1
                            ));
                        } else {
                            grand_total = grand_total.saturating_add(round_ccy_2(lt));
                        }
                    } else {
                        let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
                        let pr = get_opt_dec(line, &["unit_price", "unit_cost"])
                            .unwrap_or(Decimal::ZERO);
                        if qty <= Decimal::ZERO || pr <= Decimal::ZERO {
                            errors.push(format!(
                                "invoice {n} line {}: qty and unit_price must be positive",
                                li + 1
                            ));
                        } else if let Some(ext) = qty.checked_mul(pr) {
                            grand_total = grand_total.saturating_add(round_ccy_2(ext));
                        } else {
                            errors.push(format!("invoice {n} line {}: amount overflow", li + 1));
                        }
                    }
                }
            } else if let Some(amt) = get_opt_dec(inv, &["line_total", "total", "grand_total", "amount"]) {
                if amt <= Decimal::ZERO {
                    errors.push(format!("invoice {n}: total must be positive, got {amt}"));
                } else {
                    grand_total = grand_total.saturating_add(round_ccy_2(amt));
                }
            } else if let Some(pr) = get_opt_dec(inv, &["unit_price", "unit_cost"]) {
                let qty = get_opt_dec(inv, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
                if qty <= Decimal::ZERO || pr <= Decimal::ZERO {
                    errors.push(format!("invoice {n}: qty and unit_price must be positive"));
                } else if let Some(ext) = qty.checked_mul(pr) {
                    grand_total = grand_total.saturating_add(round_ccy_2(ext));
                } else {
                    errors.push(format!("invoice {n}: amount overflow"));
                }
            } else {
                errors.push(format!("invoice {n}: requires positive lines, line_total, or total"));
            }
        }
        evidence.insert("invoice_count".to_string(), json!(invoices.len()));
        evidence.insert("grand_total".to_string(), Value::String(grand_total.to_string()));
        if errors.is_empty() {
            checks.push(
                VerificationCheck::pass(
                    "batch_invoices_valid",
                    format!("Verified {} invoices totaling {grand_total}", invoices.len()),
                )
                .with_code("INV-BATCH-002"),
            );
        } else {
            checks.push(
                VerificationCheck::fail("batch_invoices_valid", errors.join("; "))
                    .with_code("INV-BATCH-002"),
            );
        }
        check_coa_accounts(&accounts_used, ctx, checks);
    } else if let Some(ids) = p
        .get("visit_ids")
        .or_else(|| p.get("customer_ids"))
        .and_then(Value::as_array)
        && !ids.is_empty()
    {
        evidence.insert("target_count".to_string(), json!(ids.len()));
        checks.push(
            VerificationCheck::pass(
                "batch_invoices_valid",
                format!("Verified batch invoice run targeting {} record(s)", ids.len()),
            )
            .with_code("INV-BATCH-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "batch_non_empty",
                "Batch invoices payload requires non-empty 'invoices', 'visit_ids', or 'customer_ids'",
            )
            .with_code("INV-BATCH-001"),
        );
    }
}

fn verify_build_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let item = get_opt_str(
        p,
        &["finished_part", "finished_item_id", "part_id", "assembly_id", "item_id"],
    );
    if item.is_none() {
        checks.push(
            VerificationCheck::fail(
                "build_item_present",
                "Build proposal requires finished_part / finished_item_id / part_id",
            )
            .with_code("BUILD-ITEM-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "build_item_present",
                format!("Finished assembly item '{}' present", item.unwrap()),
            )
            .with_code("BUILD-ITEM-001"),
        );
    }

    let qty = get_opt_dec(p, &["units", "quantity", "qty"]).unwrap_or(Decimal::ZERO);
    if qty <= Decimal::ZERO {
        checks.push(
            VerificationCheck::fail("build_qty_positive", format!("Build quantity must be positive, got {qty}"))
                .with_code("BUILD-QTY-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "build_qty_positive",
                format!("Build quantity {qty} > 0"),
            )
            .with_code("BUILD-QTY-001"),
        );
    }

    if let Some(serials) = p
        .get("serials")
        .or_else(|| p.get("serial_numbers"))
        .and_then(Value::as_array)
        && !serials.is_empty()
    {
        let units_int = qty.normalize().to_string().parse::<usize>().ok();
        if units_int != Some(serials.len()) {
            checks.push(
                VerificationCheck::fail(
                    "build_serials_match_units",
                    format!(
                        "Serial count ({}) must match build units ({qty})",
                        serials.len()
                    ),
                )
                .with_code("BUILD-SER-001"),
            );
        } else {
            checks.push(
                VerificationCheck::pass(
                    "build_serials_match_units",
                    format!("Serial count ({}) matches build units", serials.len()),
                )
                .with_code("BUILD-SER-001"),
            );
        }
    }

    if let Some(comps) = p
        .get("components")
        .or_else(|| p.get("bom_lines"))
        .or_else(|| p.get("component_consumption"))
        .and_then(Value::as_array)
    {
        let mut bad = Vec::new();
        for (i, c) in comps.iter().enumerate() {
            if get_opt_str(c, &["part_id", "item_id", "component_item_id"]).is_none() {
                bad.push(format!("component {}: missing part_id", i + 1));
            }
            let cqty = get_opt_dec(
                c,
                &["qty_per_unit", "qty_per", "gross_required", "total_qty", "quantity", "qty"],
            )
            .unwrap_or(Decimal::ZERO);
            if cqty <= Decimal::ZERO {
                bad.push(format!("component {}: qty must be positive", i + 1));
            }
        }
        if bad.is_empty() {
            checks.push(
                VerificationCheck::pass(
                    "build_components_valid",
                    format!("All {} build component line(s) valid", comps.len()),
                )
                .with_code("BUILD-COMP-001"),
            );
        } else {
            checks.push(
                VerificationCheck::fail("build_components_valid", bad.join("; "))
                    .with_code("BUILD-COMP-001"),
            );
        }
        evidence.insert("component_count".to_string(), json!(comps.len()));
    }
    evidence.insert("quantity".to_string(), Value::String(qty.to_string()));
}

fn verify_purchase_order_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    if get_opt_str(p, &["vendor_id", "vendor"]).is_none() {
        checks.push(
            VerificationCheck::fail("po_vendor_present", "Purchase order requires vendor_id")
                .with_code("PO-VEND-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass("po_vendor_present", "Vendor ID present")
                .with_code("PO-VEND-001"),
        );
    }

    let mut total = Decimal::ZERO;
    let mut errors = Vec::new();
    let mut line_count = 0usize;

    if let Some(lines) = p.get("lines").and_then(Value::as_array) {
        if lines.is_empty() {
            errors.push("PO 'lines' array cannot be empty".to_string());
        }
        for (idx, line) in lines.iter().enumerate() {
            line_count += 1;
            let ln = idx + 1;
            if get_opt_str(line, &["part_id", "item_id"]).is_none() {
                errors.push(format!("line {ln}: missing part_id"));
            }
            let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
            let cost = get_opt_dec(line, &["unit_cost_6dp", "unit_cost", "unit_price"]);
            if qty <= Decimal::ZERO {
                errors.push(format!("line {ln}: quantity must be positive, got {qty}"));
                continue;
            }
            match cost {
                Some(c) if c > Decimal::ZERO => match qty.checked_mul(c) {
                    Some(ext) => match total.checked_add(ext) {
                        Some(t) => total = t,
                        None => errors.push(format!("line {ln}: PO total overflow")),
                    },
                    None => errors.push(format!("line {ln}: qty * unit_cost overflow")),
                },
                Some(c) => errors.push(format!("line {ln}: unit_cost must be positive, got {c}")),
                None => errors.push(format!("line {ln}: missing unit_cost_6dp / unit_cost / unit_price")),
            }
        }
    } else {
        line_count = 1;
        if get_opt_str(p, &["part_id", "item_id"]).is_none() {
            errors.push("PO requires either 'lines' array or top-level 'part_id'".to_string());
        }
        let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
        let cost = get_opt_dec(p, &["unit_cost_6dp", "unit_cost", "unit_price"]);
        if qty <= Decimal::ZERO {
            errors.push(format!("PO quantity must be positive, got {qty}"));
        }
        match cost {
            Some(c) if c > Decimal::ZERO => match qty.checked_mul(c) {
                Some(ext) => total = ext,
                None => errors.push("PO qty * unit_cost overflow".to_string()),
            },
            Some(c) => errors.push(format!("PO unit_cost must be positive, got {c}")),
            None => errors.push("PO missing positive unit_cost_6dp / unit_cost / unit_price".to_string()),
        }
    }

    evidence.insert("line_count".to_string(), json!(line_count));
    evidence.insert("computed_total".to_string(), Value::String(round_ccy_2(total).to_string()));

    if errors.is_empty() && total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "po_positive_qty_and_cost",
                format!(
                    "PO lines valid with positive qty & unit cost (total {})",
                    round_ccy_2(total)
                ),
            )
            .with_code("PO-AMT-001"),
        );
    } else {
        checks.push(
            VerificationCheck::fail("po_positive_qty_and_cost", errors.join("; "))
                .with_code("PO-AMT-001"),
        );
    }
}

fn verify_reschedule_po_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["po_id"]) {
        Some(po_id) => {
            evidence.insert("po_id".to_string(), Value::String(po_id.to_string()));
            checks.push(
                VerificationCheck::pass("po_id_present", format!("PO '{po_id}' identified"))
                    .with_code("PO-RESCH-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail("po_id_present", "Reschedule PO requires po_id")
                    .with_code("PO-RESCH-001"),
            );
        }
    }
    match get_opt_str(p, &["new_expected_delivery", "target_date"])
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
    {
        Some(dt) => {
            evidence.insert("new_expected_delivery".to_string(), Value::String(dt.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "reschedule_date_valid",
                    format!("Target delivery date {dt} valid"),
                )
                .with_code("PO-RESCH-002"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "reschedule_date_valid",
                    "Reschedule PO requires valid YYYY-MM-DD new_expected_delivery",
                )
                .with_code("PO-RESCH-002"),
            );
        }
    }
}

fn verify_cancel_po_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["po_id"]) {
        Some(po_id) => {
            evidence.insert("po_id".to_string(), Value::String(po_id.to_string()));
            checks.push(
                VerificationCheck::pass("po_id_present", format!("PO '{po_id}' identified"))
                    .with_code("PO-CANC-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail("po_id_present", "Cancel PO requires po_id")
                    .with_code("PO-CANC-001"),
            );
        }
    }
}

fn verify_reschedule_wo_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["work_order_id", "wo_id"]) {
        Some(wo_id) => {
            evidence.insert("work_order_id".to_string(), Value::String(wo_id.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "wo_id_present",
                    format!("Work order '{wo_id}' identified"),
                )
                .with_code("WO-RESCH-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail("wo_id_present", "Reschedule WO requires work_order_id")
                    .with_code("WO-RESCH-001"),
            );
        }
    }
    let start = get_opt_str(p, &["new_planned_start"])
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    let due = get_opt_str(p, &["new_planned_due", "target_date"])
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    match (start, due) {
        (Some(s), Some(d)) if d >= s => {
            evidence.insert("new_planned_start".to_string(), Value::String(s.to_string()));
            evidence.insert("new_planned_due".to_string(), Value::String(d.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "reschedule_dates_valid",
                    format!("Work order window {s} -> {d} valid"),
                )
                .with_code("WO-RESCH-002"),
            );
        }
        (Some(s), Some(d)) => {
            checks.push(
                VerificationCheck::fail(
                    "reschedule_dates_valid",
                    format!("new_planned_due ({d}) precedes new_planned_start ({s})"),
                )
                .with_code("WO-RESCH-002"),
            );
        }
        _ => {
            checks.push(
                VerificationCheck::fail(
                    "reschedule_dates_valid",
                    "Reschedule WO requires valid YYYY-MM-DD new_planned_start and new_planned_due",
                )
                .with_code("WO-RESCH-002"),
            );
        }
    }
}

fn resolve_block_release_targets(
    block_kind: Option<&str>,
    clear_delivery_flag: bool,
    clear_billing_flag: bool,
) -> (bool, bool) {
    let mut clear_delivery = clear_delivery_flag;
    let mut clear_billing = clear_billing_flag;
    if let Some(kind) = block_kind.map(str::trim).filter(|s| !s.is_empty()) {
        match kind.to_ascii_lowercase().as_str() {
            "delivery" | "delivery_block" => clear_delivery = true,
            "billing" | "billing_block" => clear_billing = true,
            "both" | "all" => {
                clear_delivery = true;
                clear_billing = true;
            }
            _ => {}
        }
    }
    (clear_delivery, clear_billing)
}

fn is_engineering_block_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "02"
        || lower.starts_with("02 ")
        || lower.starts_with("02-")
        || lower.starts_with("02:")
        || lower.contains("eng")
        || lower.contains("eco")
        || lower.contains("cad")
        || lower.contains("design")
        || lower.contains("drawing")
        || lower.contains("spec")
}

fn is_engineering_block_release(payload: &Value, live_delivery_block: Option<&str>) -> bool {
    // When a live delivery_block is persisted on the Sales Order in SQLite, classify
    // Engineering vs Finance STRICTLY from the live DB value so caller-supplied payload
    // fields can never reclassify a Finance/commercial block as Engineering.
    if let Some(live) = live_delivery_block.map(str::trim).filter(|s| !s.is_empty()) {
        return is_engineering_block_text(live);
    }
    if payload
        .get("is_engineering_block")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    if let Some(scope) = get_opt_str(payload, &["block_scope", "scope"]) {
        let s = scope.to_ascii_lowercase();
        if s == "engineering" || s == "eng" {
            return true;
        }
    }
    if let Some(dept) = get_opt_str(payload, &["department"]) {
        let d = dept.to_ascii_lowercase();
        if d == "engineering" || d == "eng" {
            return true;
        }
    }
    if let Some(code) = get_opt_str(payload, &["delivery_block_code", "delivery_block"])
        && is_engineering_block_text(code)
    {
        return true;
    }
    false
}

fn governed_required_roles_for_proposal(
    kind: ProposalKind,
    payload: &Value,
) -> Option<Vec<Role>> {
    match kind {
        ProposalKind::CreditRelease | ProposalKind::PricingApproval => {
            Some(vec![Role::Accountant, Role::Admin])
        }
        ProposalKind::BlockRelease => {
            let block_kind = get_opt_str(payload, &["block_kind", "block_type"]);
            let clear_delivery_flag = payload
                .get("clear_delivery_block")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let clear_billing_flag = payload
                .get("clear_billing_block")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (clear_delivery, clear_billing) =
                resolve_block_release_targets(block_kind, clear_delivery_flag, clear_billing_flag);
            let is_eng = is_engineering_block_release(payload, None);
            if clear_delivery && is_eng && !clear_billing {
                Some(vec![Role::Engineer, Role::Admin])
            } else if clear_delivery && is_eng && clear_billing {
                Some(vec![Role::Admin])
            } else {
                Some(vec![Role::Accountant, Role::Admin])
            }
        }
        _ => None,
    }
}

fn verify_governed_sales_release_authority(
    actor: &Actor,
    kind: ProposalKind,
    payload: &Value,
    company: &CompanyCode,
    live_delivery_block: Option<&str>,
    action_label: &str,
) -> ErpResult<()> {
    match kind {
        ProposalKind::CreditRelease => {
            if !actor.has_permission(Permission::PostJournal) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: format!(
                        "{action_label} (credit_release requires Accountant or Admin)"
                    ),
                    company: company.as_str().to_string(),
                });
            }
        }
        ProposalKind::PricingApproval => {
            if !actor.has_permission(Permission::PostJournal) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: format!(
                        "{action_label} (pricing_approval requires Accountant or Admin)"
                    ),
                    company: company.as_str().to_string(),
                });
            }
        }
        ProposalKind::BlockRelease => {
            let block_kind = get_opt_str(payload, &["block_kind", "block_type"]);
            let clear_delivery_flag = payload
                .get("clear_delivery_block")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let clear_billing_flag = payload
                .get("clear_billing_block")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (clear_delivery, clear_billing) =
                resolve_block_release_targets(block_kind, clear_delivery_flag, clear_billing_flag);
            let is_eng = is_engineering_block_release(payload, live_delivery_block);

            if clear_billing && !actor.has_permission(Permission::PostJournal) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: format!(
                        "{action_label} (clear_billing_block requires Accountant or Admin)"
                    ),
                    company: company.as_str().to_string(),
                });
            }
            if clear_delivery {
                if is_eng {
                    if !actor.has_permission(Permission::ApproveEco) {
                        return Err(ErpError::Unauthorized {
                            actor: actor.id.clone(),
                            permission: format!(
                                "{action_label} (engineering delivery block release requires Engineer or Admin)"
                            ),
                            company: company.as_str().to_string(),
                        });
                    }
                } else if !actor.has_permission(Permission::PostJournal) {
                    return Err(ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: format!(
                            "{action_label} (delivery block release requires Accountant or Admin)"
                        ),
                        company: company.as_str().to_string(),
                    });
                }
            }
            if !clear_delivery && !clear_billing && !actor.has_permission(Permission::PostJournal) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: format!("{action_label} (block_release requires Accountant or Admin)"),
                    company: company.as_str().to_string(),
                });
            }
        }
        _ => {}
    }
    Ok(())
}

fn verify_pricing_approval_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["sales_order_id", "so_id", "order_id"]) {
        Some(so_id) => {
            evidence.insert("sales_order_id".to_string(), Value::String(so_id.to_string()));
            if let Some(cid) = get_opt_str(p, &["customer_id"]) {
                evidence.insert("customer_id".to_string(), Value::String(cid.to_string()));
            }
            if let Some(unit_price) = get_opt_dec(p, &["approved_unit_price"]) {
                evidence.insert(
                    "approved_unit_price".to_string(),
                    Value::String(unit_price.normalize().to_string()),
                );
            }
            if let Some(margin) = get_opt_dec(p, &["approved_margin_pct"]) {
                evidence.insert(
                    "approved_margin_pct".to_string(),
                    Value::String(margin.normalize().to_string()),
                );
            }
            checks.push(
                VerificationCheck::pass(
                    "pricing_approval_so_present",
                    format!("Sales order '{so_id}' targeted for pricing margin-floor override"),
                )
                .with_code("SD-PRC-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "pricing_approval_so_present",
                    "Pricing approval requires sales_order_id",
                )
                .with_code("SD-PRC-001"),
            );
        }
    }

    let has_reason = get_opt_str(p, &["reason"]).is_some() || !req.summary.trim().is_empty();
    if has_reason {
        checks.push(
            VerificationCheck::pass(
                "pricing_approval_reason_present",
                "Pricing margin override justification recorded",
            )
            .with_code("SD-PRC-002"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "pricing_approval_reason_present",
                "Pricing approval requires a reason or summary",
            )
            .with_code("SD-PRC-002"),
        );
    }
}

fn verify_credit_release_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["sales_order_id", "so_id", "order_id"]) {
        Some(so_id) => {
            evidence.insert("sales_order_id".to_string(), Value::String(so_id.to_string()));
            if let Some(cid) = get_opt_str(p, &["customer_id"]) {
                evidence.insert("customer_id".to_string(), Value::String(cid.to_string()));
            }
            checks.push(
                VerificationCheck::pass(
                    "credit_release_so_present",
                    format!("Sales order '{so_id}' targeted for credit release"),
                )
                .with_code("SD-CRD-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "credit_release_so_present",
                    "Credit release requires sales_order_id",
                )
                .with_code("SD-CRD-001"),
            );
        }
    }

    let has_reason = get_opt_str(p, &["reason"]).is_some() || !req.summary.trim().is_empty();
    if has_reason {
        checks.push(
            VerificationCheck::pass(
                "credit_release_reason_present",
                "Credit release justification recorded",
            )
            .with_code("SD-CRD-002"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "credit_release_reason_present",
                "Credit release requires a reason or summary",
            )
            .with_code("SD-CRD-002"),
        );
    }
}

fn verify_block_release_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["sales_order_id", "so_id", "order_id"]) {
        Some(so_id) => {
            evidence.insert("sales_order_id".to_string(), Value::String(so_id.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "block_release_so_present",
                    format!("Sales order '{so_id}' targeted for block release"),
                )
                .with_code("SD-BLK-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "block_release_so_present",
                    "Block release requires sales_order_id",
                )
                .with_code("SD-BLK-001"),
            );
        }
    }

    let block_kind = get_opt_str(p, &["block_kind", "block_type"]);
    let clear_delivery_flag = p
        .get("clear_delivery_block")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_billing_flag = p
        .get("clear_billing_block")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (clear_delivery, clear_billing) =
        resolve_block_release_targets(block_kind, clear_delivery_flag, clear_billing_flag);
    evidence.insert("clear_delivery_block".to_string(), json!(clear_delivery));
    evidence.insert("clear_billing_block".to_string(), json!(clear_billing));

    if clear_delivery || clear_billing {
        let mut targets = Vec::new();
        if clear_delivery {
            targets.push("delivery_block");
        }
        if clear_billing {
            targets.push("billing_block");
        }
        checks.push(
            VerificationCheck::pass(
                "block_release_target_present",
                format!("Scheduled to clear {}", targets.join(" and ")),
            )
            .with_code("SD-BLK-002"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "block_release_target_present",
                "Block release must specify block_kind ('delivery', 'billing', or 'both') or clear_delivery_block / clear_billing_block",
            )
            .with_code("SD-BLK-002"),
        );
    }
}

fn verify_stock_transfer_payload(
    req: &StageProposalRequest,
    actor: &Actor,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let part_id = get_opt_str(p, &["part_id", "item_id"]);
    let from_plant = get_opt_str(p, &["from_plant", "source_plant"]);
    let to_plant = get_opt_str(p, &["to_plant", "target_plant"])
        .or_else(|| req.plant.as_ref().map(PlantId::as_str));
    let from_company = get_opt_str(p, &["from_company", "source_company"])
        .map(CompanyCode::new)
        .unwrap_or_else(|| req.company.clone());
    let to_company = get_opt_str(p, &["to_company", "target_company"])
        .map(CompanyCode::new)
        .unwrap_or_else(|| req.company.clone());
    let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);

    if part_id.is_none() {
        checks.push(
            VerificationCheck::fail("sto_part_present", "Stock transfer requires part_id")
                .with_code("STO-PART-001"),
        );
    }
    if qty <= Decimal::ZERO {
        checks.push(
            VerificationCheck::fail("sto_qty_positive", format!("Transfer quantity must be positive, got {qty}"))
                .with_code("STO-QTY-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "sto_qty_positive",
                format!("Transfer quantity {qty} > 0"),
            )
            .with_code("STO-QTY-001"),
        );
    }

    match (from_plant, to_plant) {
        (Some(fp), Some(tp)) => {
            if fp == tp && from_company == to_company {
                checks.push(
                    VerificationCheck::fail(
                        "sto_distinct_plants",
                        format!("Source and destination plant cannot be identical ('{fp}')"),
                    )
                    .with_code("STO-PLANT-001"),
                );
            } else {
                checks.push(
                    VerificationCheck::pass(
                        "sto_distinct_plants",
                        format!("Transfer lane {from_company}/{fp} -> {to_company}/{tp}"),
                    )
                    .with_code("STO-PLANT-001"),
                );
            }
            let fp_id = PlantId::new(fp);
            let tp_id = PlantId::new(tp);
            if !actor.can_access_scope(&from_company, Some(&fp_id))
                || !actor.can_access_scope(&to_company, Some(&tp_id))
            {
                checks.push(
                    VerificationCheck::fail(
                        "sto_cross_plant_scope",
                        format!(
                            "Actor '{}' lacks scope for both {from_company}/{fp} and {to_company}/{tp}",
                            actor.id
                        ),
                    )
                    .with_code("STO-SCOPE-001"),
                );
            } else {
                checks.push(
                    VerificationCheck::pass(
                        "sto_cross_plant_scope",
                        "Actor authorized on both source and destination plants",
                    )
                    .with_code("STO-SCOPE-001"),
                );
            }

            // Verify real UNRESTRICTED stock at source plant (STRICTLY excluding ProjectQStock/Quarantine/Blocked).
            if let (Some(store), Some(pid)) = (ctx.store, part_id) {
                match StockLedger::project(store, &from_company) {
                    Ok(ledger) => {
                        let mut unrestricted = Decimal::ZERO;
                        let mut q_stock = Decimal::ZERO;
                        for pos in ledger.positions() {
                            if pos.key.plant == fp_id
                                && pos.key.part_id.as_str() == pid
                                && pos.on_hand > Decimal::ZERO
                            {
                                match pos.key.bucket {
                                    StockBucket::Unrestricted => unrestricted += pos.available(),
                                    StockBucket::ProjectQStock(_) => q_stock += pos.on_hand,
                                    _ => {}
                                }
                            }
                        }
                        evidence.insert(
                            "source_unrestricted_available".to_string(),
                            Value::String(unrestricted.to_string()),
                        );
                        evidence.insert(
                            "source_excluded_project_q_stock".to_string(),
                            Value::String(q_stock.to_string()),
                        );
                        if unrestricted >= qty && qty > Decimal::ZERO {
                            checks.push(
                                VerificationCheck::pass(
                                    "source_unrestricted_stock",
                                    format!(
                                        "Source plant '{fp}' holds {unrestricted} unrestricted of '{pid}' (>= {qty}; excluded {q_stock} ProjectQStock)"
                                    ),
                                )
                                .with_code("STO-STK-001"),
                            );
                        } else {
                            checks.push(
                                VerificationCheck::fail(
                                    "source_unrestricted_stock",
                                    format!(
                                        "Insufficient unrestricted stock of '{pid}' at '{fp}': available {unrestricted} < requested {qty} (excluded {q_stock} ProjectQStock)"
                                    ),
                                )
                                .with_code("STO-STK-001"),
                            );
                        }
                    }
                    Err(e) => {
                        checks.push(
                            VerificationCheck::fail(
                                "source_unrestricted_stock",
                                format!("Failed projecting source stock ledger: {e}"),
                            )
                            .with_code("STO-STK-002"),
                        );
                    }
                }
            }
        }
        _ => {
            checks.push(
                VerificationCheck::fail(
                    "sto_plants_present",
                    "Stock transfer requires both from_plant and to_plant",
                )
                .with_code("STO-PLANT-002"),
            );
        }
    }
}

#[derive(Debug, Deserialize)]
struct InlineSolidDto {
    name: String,
    #[serde(default)]
    color: Option<[f64; 3]>,
    positions: Vec<[f32; 3]>,
    #[serde(default)]
    normals: Vec<[f32; 3]>,
    #[serde(default)]
    indices: Vec<u32>,
    #[serde(default)]
    faces: Vec<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
struct InlineSceneDto {
    #[serde(default)]
    digest: String,
    solids: Vec<InlineSolidDto>,
    #[serde(default)]
    meta: Value,
}

fn parse_inline_scene_value(val: &Value) -> Option<Scene> {
    let dto: InlineSceneDto = serde_json::from_value(val.clone()).ok()?;
    let solids = dto
        .solids
        .into_iter()
        .map(|s| {
            let normals = if s.normals.len() == s.positions.len() {
                s.normals
            } else {
                vec![[0.0, 0.0, 1.0]; s.positions.len()]
            };
            Solid {
                name: s.name,
                color: s.color,
                positions: s.positions,
                normals,
                colors: None,
                uv: None,
                indices: s.indices,
                faces: s.faces,
                face_sources: None,
                features: Vec::new(),
            }
        })
        .collect();
    Some(Scene {
        digest: dto.digest,
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: dto.meta,
    })
}

fn verify_bom_substitute_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let parent = get_opt_str(p, &["parent_part_id", "parent_item_id"]);
    let orig = get_opt_str(p, &["original_part_id", "replaces_part_id"]);
    let sub = get_opt_str(p, &["substitute_part_id", "new_part_id"]);

    if parent.is_none() || orig.is_none() || sub.is_none() {
        checks.push(
            VerificationCheck::fail(
                "bom_substitute_parts",
                "BOM substitute requires parent_part_id, original_part_id, and substitute_part_id",
            )
            .with_code("SUB-PART-001"),
        );
    } else if orig == sub {
        checks.push(
            VerificationCheck::fail(
                "bom_substitute_parts",
                "substitute_part_id must differ from original_part_id",
            )
            .with_code("SUB-PART-002"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "bom_substitute_parts",
                format!("Substitute {} -> {} on {}", orig.unwrap(), sub.unwrap(), parent.unwrap()),
            )
            .with_code("SUB-PART-001"),
        );
    }

    if let Some(qty_per) = get_opt_dec(p, &["qty_per"]) {
        if qty_per <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    "bom_substitute_qty_per",
                    format!("qty_per must be positive, got {qty_per}"),
                )
                .with_code("SUB-QTY-001"),
            );
        } else {
            checks.push(
                VerificationCheck::pass(
                    "bom_substitute_qty_per",
                    format!("qty_per {qty_per} > 0"),
                )
                .with_code("SUB-QTY-001"),
            );
        }
    }

    // Real 3D `bomcad-fit` clearance check whenever geometry is supplied (via ctx or inline JSON).
    let inline_scene: Option<Scene> = p
        .get("assembly_scene")
        .or_else(|| p.get("scene"))
        .and_then(parse_inline_scene_value);
    let inline_specs: Vec<SubstituteFitSpec> = p
        .get("fit_specs")
        .and_then(|v| serde_json::from_value::<Vec<SubstituteFitSpec>>(v.clone()).ok())
        .unwrap_or_default();

    let scene_opt = ctx.fit_scene.or(inline_scene.as_ref());
    let specs: &[SubstituteFitSpec] = if !ctx.fit_specs.is_empty() {
        &ctx.fit_specs
    } else {
        &inline_specs
    };

    if let Some(scene) = scene_opt {
        run_fit_verification_gate(scene, specs, ctx.fit_options.as_ref(), checks, evidence);
    } else if let (Some(gap), Some(inter)) = (
        p.get("measured_min_gap_mm").and_then(Value::as_f64),
        p.get("measured_interference_mm3").and_then(Value::as_f64),
    ) {
        evidence.insert("measured_min_gap_mm".to_string(), json!(gap));
        evidence.insert("measured_interference_mm3".to_string(), json!(inter));
        if gap.is_finite()
            && gap >= 0.0
            && inter.is_finite()
            && (0.0..=CONTACT_RESIDUE_MM3).contains(&inter)
        {
            checks.push(
                VerificationCheck::pass(
                    "fit_3d_clearance",
                    format!(
                        "Pre-measured 3D fit verified: min gap {gap:.3} mm, interference {inter:.3} mm³"
                    ),
                )
                .with_code("FIT-3D-001"),
            );
        } else {
            checks.push(
                VerificationCheck::fail(
                    "fit_3d_clearance",
                    format!(
                        "3D fit clearance failed: min gap {gap:.3} mm, interference {inter:.3} mm³"
                    ),
                )
                .with_code("FIT-3D-001"),
            );
        }
    } else {
        checks.push(
            VerificationCheck::fail(
                "fit_3d_clearance",
                "BOM substitute requires 3D assembly geometry + fit_specs or verified bomcad-fit measurements",
            )
            .with_code("FIT-3D-002"),
        );
    }
}

fn verify_invoice_block_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    match get_opt_str(p, &["invoice_id"]) {
        Some(inv_id) => {
            evidence.insert("invoice_id".to_string(), Value::String(inv_id.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "invoice_id_present",
                    format!("Invoice '{inv_id}' identified"),
                )
                .with_code("AP-BLK-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail("invoice_id_present", "Invoice block proposal requires invoice_id")
                    .with_code("AP-BLK-001"),
            );
        }
    }

    let reason_count = ["match_block_reasons", "block_reasons", "schema_errors", "line_discrepancies"]
        .iter()
        .filter_map(|k| p.get(*k).and_then(Value::as_array))
        .map(Vec::len)
        .sum::<usize>();
    evidence.insert("discrepancy_count".to_string(), json!(reason_count));

    if reason_count > 0 {
        checks.push(
            VerificationCheck::pass(
                "block_evidence_present",
                format!("Recorded {reason_count} concrete 3-way match / schema discrepancy item(s)"),
            )
            .with_code("AP-BLK-002"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "block_evidence_present",
                "Invoice 3-way block requires at least one schema_error, match_block_reason, or line_discrepancy",
            )
            .with_code("AP-BLK-002"),
        );
    }
}

fn verify_sap_repair_payload(
    req: &StageProposalRequest,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let code = get_opt_str(p, &["anomaly_code", "repair_kind", "action"]);
    let record_key = get_opt_str(p, &["record_key", "record_id", "part_id", "doc_num", "edge_parent"]);

    match code {
        Some(c) => {
            evidence.insert("anomaly_code".to_string(), Value::String(c.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "sap_anomaly_identified",
                    format!("SAP repair targets anomaly '{c}'"),
                )
                .with_code("SAP-REP-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "sap_anomaly_identified",
                    "SAP repair proposal requires anomaly_code or action",
                )
                .with_code("SAP-REP-001"),
            );
        }
    }

    match record_key {
        Some(rk) => {
            evidence.insert("record_key".to_string(), Value::String(rk.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "sap_target_record_present",
                    format!("Target SAP record '{rk}' identified"),
                )
                .with_code("SAP-REP-002"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "sap_target_record_present",
                    "SAP repair proposal requires record_key, record_id, part_id, or doc_num",
                )
                .with_code("SAP-REP-002"),
            );
        }
    }
}

fn verify_eco_proposal_payload(
    req: &StageProposalRequest,
    ctx: &VerificationContext<'_>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
    let eco_ref = get_opt_str(p, &["eco_id", "part_id", "affected_part_id"]);
    match eco_ref {
        Some(r) => {
            evidence.insert("eco_reference".to_string(), Value::String(r.to_string()));
            checks.push(
                VerificationCheck::pass(
                    "eco_target_present",
                    format!("ECO target '{r}' identified"),
                )
                .with_code("ECO-TGT-001"),
            );
        }
        None => {
            checks.push(
                VerificationCheck::fail(
                    "eco_target_present",
                    "ECO proposal requires eco_id or part_id",
                )
                .with_code("ECO-TGT-001"),
            );
        }
    }

    if get_opt_str(p, &["reason", "description", "change_summary"]).is_none()
        && p.get("bom_changes").and_then(Value::as_array).is_none_or(Vec::is_empty)
        && p.get("changes").and_then(Value::as_array).is_none_or(Vec::is_empty)
    {
        checks.push(
            VerificationCheck::fail(
                "eco_rationale_present",
                "ECO proposal requires reason/change_summary or non-empty bom_changes",
            )
            .with_code("ECO-RSN-001"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "eco_rationale_present",
                "ECO engineering rationale / change list present",
            )
            .with_code("ECO-RSN-001"),
        );
    }

    // Optional real 3D `bomcad-fit` verification when ECO attaches CAD geometry.
    let inline_scene: Option<Scene> = p
        .get("assembly_scene")
        .or_else(|| p.get("scene"))
        .and_then(parse_inline_scene_value);
    let inline_specs: Vec<SubstituteFitSpec> = p
        .get("fit_specs")
        .and_then(|v| serde_json::from_value::<Vec<SubstituteFitSpec>>(v.clone()).ok())
        .unwrap_or_default();

    let scene_opt = ctx.fit_scene.or(inline_scene.as_ref());
    let specs: &[SubstituteFitSpec] = if !ctx.fit_specs.is_empty() {
        &ctx.fit_specs
    } else {
        &inline_specs
    };
    if let Some(scene) = scene_opt {
        run_fit_verification_gate(scene, specs, ctx.fit_options.as_ref(), checks, evidence);
    }
}

fn run_fit_verification_gate(
    scene: &Scene,
    specs: &[SubstituteFitSpec],
    fit_opts: Option<&FitOptions>,
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    match evaluate_substitute_geometry(scene, specs, fit_opts) {
        Ok(eval) => {
            evidence.insert("fit_3d_passed".to_string(), json!(eval.passed));
            evidence.insert("worst_gap_mm".to_string(), json!(eval.worst_gap_mm));
            evidence.insert(
                "total_interference_mm3".to_string(),
                json!(eval.total_interference_mm3),
            );
            if let Ok(v) = serde_json::to_value(&eval.fit_checks) {
                evidence.insert("fit_checks".to_string(), v);
            }
            if eval.passed {
                checks.push(
                    VerificationCheck::pass(
                        "fit_3d_clearance",
                        format!(
                            "3D bomcad-fit verified ({} check(s)): min gap {:.3} mm, interference {:.3} mm³",
                            eval.fit_checks.len(),
                            eval.worst_gap_mm,
                            eval.total_interference_mm3
                        ),
                    )
                    .with_code("FIT-3D-001"),
                );
            } else {
                let reason = eval
                    .rejection_reason
                    .unwrap_or_else(|| "3D fit interference or clearance violation".to_string());
                checks.push(
                    VerificationCheck::fail("fit_3d_clearance", reason).with_code("FIT-3D-001"),
                );
            }
        }
        Err(e) => {
            checks.push(
                VerificationCheck::fail("fit_3d_clearance", format!("3D fit evaluation error: {e}"))
                    .with_code("FIT-3D-003"),
            );
        }
    }
}

fn parse_sequential_prop_number(id: &str) -> Option<u64> {
    let rest = id.strip_prefix("PROP-")?;
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        rest.parse::<u64>().ok()
    } else {
        None
    }
}

fn collect_known_proposal_ids(
    in_memory: &BTreeMap<String, ProposalRecord>,
    store: &dyn EventStore,
) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = in_memory.keys().cloned().collect();
    if let Ok(events) = store.query(&EventFilter {
        aggregate_type: Some(PROPOSAL_AGGREGATE_TYPE.to_string()),
        event_type: Some(EVENT_PROPOSAL_CREATED.to_string()),
        ..Default::default()
    }) {
        for ev in events {
            if !ev.aggregate_id.is_empty() {
                ids.insert(ev.aggregate_id);
            }
        }
    }
    ids
}

fn next_sequential_prop_number(known_ids: &BTreeSet<String>) -> u64 {
    let max_num = known_ids
        .iter()
        .filter_map(|id| parse_sequential_prop_number(id))
        .max()
        .unwrap_or(0);
    max_num.max(known_ids.len() as u64) + 1
}

/// Unified event-sourced cross-domain proposal bus across Books, Operations, and Engineering.
#[derive(Debug, Clone)]
pub struct ProposalBus {
    writer_id: String,
    proposals: BTreeMap<String, ProposalRecord>,
}

impl Default for ProposalBus {
    fn default() -> Self {
        Self::new()
    }
}

impl ProposalBus {
    pub fn new() -> Self {
        Self {
            writer_id: "bomcad-proposal-bus".to_string(),
            proposals: BTreeMap::new(),
        }
    }

    pub fn with_writer_id(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            proposals: BTreeMap::new(),
        }
    }

    /// Keep completed decisions in history. An open price request belongs to one set
    /// of order terms and the escalation saved with it.
    pub fn for_tenant(db: &TenantDb) -> ErpResult<Self> {
        let mut bus = Self::replay(db)?;
        db.with_reader(|conn| {
            let mut outdated = Vec::new();
            for request in bus.proposals.values().filter(|p| {
                p.kind == "pricing_approval" && !p.status.is_terminal() && p.payload.get("terms").is_some()
            }) {
                let id = request.payload["sales_order_id"].as_str().unwrap_or_default();
                let current = MasterStore::get::<SalesOrderRecord>(conn, id)?
                    .is_some_and(|stored| {
                        stored.data.company == request.company
                            && stored.data.awaiting_price(&request.id, &request.payload)
                    });
                if !current {
                    outdated.push(request.id.clone());
                }
            }
            for id in outdated {
                bus.proposals.remove(&id);
            }
            Ok(())
        })?;
        Ok(bus)
    }

    /// Deterministically replays all `proposal.*` events from `store`.
    pub fn replay(store: &dyn EventStore) -> ErpResult<Self> {
        let mut bus = Self::new();
        let events = store.query(&EventFilter {
            aggregate_type: Some(PROPOSAL_AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })?;

        for ev in events {
            match ev.event_type.as_str() {
                EVENT_PROPOSAL_CREATED => {
                    if let Ok(rec) = serde_json::from_value::<ProposalRecord>(ev.payload) {
                        bus.proposals.entry(rec.id.clone()).or_insert(rec);
                    }
                }
                EVENT_PROPOSAL_APPROVED => {
                    if let Ok(dec) = serde_json::from_value::<BusDecisionEventPayload>(ev.payload)
                        && let Some(prop) = bus.proposals.get_mut(&dec.proposal_id)
                        && prop.status == ProposalStatus::PendingApproval
                    {
                        prop.status = ProposalStatus::Approved;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_PROPOSAL_REJECTED => {
                    if let Ok(dec) = serde_json::from_value::<BusDecisionEventPayload>(ev.payload)
                        && let Some(prop) = bus.proposals.get_mut(&dec.proposal_id)
                        && matches!(
                            prop.status,
                            ProposalStatus::PendingApproval | ProposalStatus::Draft
                        )
                    {
                        prop.status = ProposalStatus::Rejected;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_PROPOSAL_EXECUTED => {
                    if let Ok(ex) = serde_json::from_value::<BusExecutedEventPayload>(ev.payload)
                        && let Some(prop) = bus.proposals.get_mut(&ex.proposal_id)
                        && prop.status == ProposalStatus::Approved
                    {
                        prop.status = ProposalStatus::Executed;
                        prop.executed_by = Some(ex.executed_by);
                        prop.executed_at = Some(ex.executed_at);
                        prop.execution_result = Some(ex.execution_result);
                    }
                }
                _ => {}
            }
        }

        Ok(bus)
    }

    /// Stages and deterministically verifies a cross-domain proposal.
    ///
    /// - Permits BOTH humans AND `Role::Agent` (`Permission::WriteDraft`).
    /// - Rejects read-only `Role::Auditor` or out-of-scope actors with `ErpError::Unauthorized`.
    /// - Runs [`verify_proposal`]: proposals passing all checks enter `PendingApproval`;
    ///   proposals failing any deterministic check remain in `Draft` (`verification.passed == false`)
    ///   and CANNOT be approved or executed.
    /// - Attaches a clickable [`DeepLink`] and emits `proposal.created` (projected atomically into
    ///   `proj_proposals` in `TenantDb`).
    pub fn propose(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        req: StageProposalRequest,
        ctx: &VerificationContext<'_>,
    ) -> ErpResult<ProposalRecord> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &req.company,
            req.plant.as_ref(),
        )?;

        if req.required_roles.contains(&Role::Auditor) {
            return Err(ErpError::Validation(
                "required_roles cannot include read-only Role::Auditor".into(),
            ));
        }

        let canonical_kind = ProposalKind::parse(&req.kind);
        let governed_roles = canonical_kind
            .and_then(|k| governed_required_roles_for_proposal(k, &req.payload));
        let default_roles = governed_roles.clone().unwrap_or_else(|| {
            canonical_kind
                .map(ProposalKind::default_required_roles)
                .unwrap_or_else(|| vec![Role::Admin])
        });

        let required_roles: Vec<Role> = if req.required_roles.is_empty() {
            default_roles
        } else {
            let filtered: Vec<Role> = req
                .required_roles
                .iter()
                .copied()
                .filter(|r| *r != Role::Agent && r.permissions().contains(&Permission::WriteDraft))
                .collect();
            if filtered.is_empty() {
                return Err(ErpError::Validation(
                    "required_roles must include at least one non-Agent write-capable human role"
                        .into(),
                ));
            }
            if let Some(allowed) = governed_roles {
                let intersected: Vec<Role> = filtered
                    .into_iter()
                    .filter(|r| allowed.contains(r))
                    .collect();
                if intersected.is_empty() {
                    return Err(ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: format!(
                            "propose_{} (required_roles must be a subset of {:?})",
                            canonical_kind.map(ProposalKind::as_str).unwrap_or("governed"),
                            allowed
                        ),
                        company: req.company.to_string(),
                    });
                }
                intersected
            } else {
                filtered
            }
        };

        let explicit_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let (initial_id, auto_seq_start) = match explicit_id {
            Some(id) => {
                if self.proposals.contains_key(&id) {
                    return Err(ErpError::Validation(format!("duplicate proposal id '{id}'")));
                }
                (id, None)
            }
            None => {
                let known_ids = collect_known_proposal_ids(&self.proposals, store);
                let mut seq = next_sequential_prop_number(&known_ids);
                while known_ids.contains(&format!("PROP-{seq:04}")) {
                    seq += 1;
                }
                (format!("PROP-{seq:04}"), Some(seq))
            }
        };

        let verification = verify_proposal(&req, actor, ctx);
        let status = if verification.passed {
            ProposalStatus::PendingApproval
        } else {
            ProposalStatus::Draft
        };

        let kind_str = canonical_kind
            .map(|k| k.as_str().to_string())
            .unwrap_or_else(|| req.kind.trim().to_string());

        let mut candidate_id = initial_id;
        let mut next_seq = auto_seq_start.map(|s| s + 1);
        let max_attempts: usize = if next_seq.is_some() { 64 } else { 1 };
        let mut final_record: Option<ProposalRecord> = None;

        for attempt in 0..max_attempts {
            let deep_link = build_proposal_deep_link(
                req.area,
                &req.company,
                req.plant.as_ref(),
                &candidate_id,
                &kind_str,
                req.tenant_slug.as_deref(),
            );

            let record = ProposalRecord::draft(
                req.area,
                kind_str.clone(),
                req.company.clone(),
                req.title.clone(),
                req.summary.clone(),
                req.source,
                actor.id.clone(),
                req.payload.clone(),
            )
            .with_id(candidate_id.clone())
            .with_plant(req.plant.clone())
            .with_required_roles(required_roles.clone())
            .with_verification(verification.clone())
            .with_deep_link(deep_link)
            .with_status(status);

            // Emit `proposal.created` with top-level `verification_passed` so `TenantDb`'s atomic
            // `proj_proposals` projection indexes `verification_passed` accurately.
            let mut event_payload = serde_json::to_value(&record)?;
            if let Some(obj) = event_payload.as_object_mut() {
                obj.insert(
                    "verification_passed".to_string(),
                    Value::Bool(record.verification.as_ref().is_some_and(|v| v.passed)),
                );
            }

            let env = EventEnvelope::new(
                record.company.clone(),
                record.plant.clone(),
                &actor.id,
                &self.writer_id,
                PROPOSAL_AGGREGATE_TYPE,
                &record.id,
                EVENT_PROPOSAL_CREATED,
                event_payload,
            );

            match store.append_expected(PROPOSAL_AGGREGATE_TYPE, &record.id, 0, &[env]) {
                Ok(_) => {
                    final_record = Some(record);
                    break;
                }
                Err(ErpError::ConcurrencyConflict { .. }) => {
                    if let Some(seq) = next_seq.as_mut() {
                        if attempt + 2 < max_attempts {
                            candidate_id = format!("PROP-{:04}", *seq);
                            *seq += 1;
                        } else {
                            let hex = Uuid::now_v7().to_string().replace('-', "");
                            candidate_id =
                                format!("PROP-{}", &hex[hex.len() - 8..].to_ascii_uppercase());
                        }
                        continue;
                    }
                    return Err(ErpError::Validation(format!(
                        "duplicate proposal id '{candidate_id}'"
                    )));
                }
                Err(e) => return Err(e),
            }
        }

        let record = final_record.ok_or_else(|| {
            ErpError::Validation(format!("duplicate proposal id '{candidate_id}'"))
        })?;
        self.proposals.insert(record.id.clone(), record.clone());
        Ok(record)
    }

    /// Idempotently stages a proposal with a deterministic `req.id`: if a proposal with the same
    /// `id` and `company` already exists in the bus, returns the existing [`ProposalRecord`]
    /// without duplicating events.
    pub fn propose_idempotent(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        req: StageProposalRequest,
        ctx: &VerificationContext<'_>,
    ) -> ErpResult<ProposalRecord> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &req.company,
            req.plant.as_ref(),
        )?;
        if let Some(id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(existing) = self.proposals.get(id)
            && existing.company == req.company
        {
            return Ok(existing.clone());
        }
        self.propose(store, actor, req, ctx)
    }

    /// Approves a verified `PendingApproval` proposal (STRICT human-only RBAC).
    ///
    /// Rejects `Role::Agent`-only and read-only `Role::Auditor` actors with `ErpError::Unauthorized`
    /// BEFORE looking up the proposal ID (preventing existence oracles).
    pub fn approve(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        decision_note: Option<String>,
    ) -> ErpResult<ProposalRecord> {
        require_bus_human_role(actor, "proposal_approve")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_bus_human_authority(actor, &proposal, "proposal_approve")?;
        validate_approvable(&proposal)?;

        let persisted = load_proposal_events(store, &proposal.id)?;
        let (persisted_status, _) = inspect_persisted_bus_state(&persisted)?;
        if persisted_status != ProposalStatus::PendingApproval {
            return Err(proposal_state_error(&proposal.id, persisted_status));
        }

        let now = Utc::now();
        let payload = BusDecisionEventPayload {
            proposal_id: proposal.id.clone(),
            status: ProposalStatus::Approved,
            decided_by: actor.id.clone(),
            decided_at: now,
            decision_note: decision_note.clone(),
        };
        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSAL_APPROVED,
            serde_json::to_value(&payload)?,
        );
        store.append_expected(
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            persisted.len() as u64,
            &[env],
        )?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Approved;
        updated.decided_by = Some(actor.id.clone());
        updated.decided_at = Some(now);
        updated.decision_note = decision_note;
        Ok(updated.clone())
    }

    /// 1-click Batch Approval of multiple verified `PendingApproval` proposals (STRICT human-only).
    ///
    /// Pre-validates RBAC, scope, verification status, and persisted state across ALL target
    /// proposals BEFORE committing any `proposal.approved` events.
    pub fn approve_batch(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        proposal_ids: &[String],
        decision_note: Option<String>,
    ) -> ErpResult<Vec<ProposalRecord>> {
        require_bus_human_role(actor, "proposal_batch_approve")?;

        if proposal_ids.is_empty() {
            return Err(ErpError::Validation(
                "proposal_ids must not be empty for batch approval".into(),
            ));
        }

        // Preserve order while deduplicating IDs.
        let mut unique_ids = Vec::with_capacity(proposal_ids.len());
        let mut seen = BTreeSet::new();
        for raw in proposal_ids {
            let id = raw.trim();
            if id.is_empty() {
                return Err(ErpError::Validation(
                    "proposal_ids cannot contain empty IDs".into(),
                ));
            }
            if seen.insert(id.to_string()) {
                unique_ids.push(id.to_string());
            }
        }

        // Pass 1: fail-closed pre-validation across all target proposals before writing any event.
        let mut expected_versions: Vec<(String, u64)> = Vec::with_capacity(unique_ids.len());
        for id in &unique_ids {
            let prop = self
                .proposals
                .get(id)
                .ok_or_else(|| ErpError::NotFound(format!("proposal '{id}' not found")))?;
            verify_bus_human_authority(actor, prop, "proposal_batch_approve")?;
            validate_approvable(prop)?;
            let persisted = load_proposal_events(store, id)?;
            let (persisted_status, _) = inspect_persisted_bus_state(&persisted)?;
            if persisted_status != ProposalStatus::PendingApproval {
                return Err(proposal_state_error(id, persisted_status));
            }
            expected_versions.push((id.clone(), persisted.len() as u64));
        }

        // Pass 2: commit `proposal.approved` for every validated proposal.
        let now = Utc::now();
        let mut approved = Vec::with_capacity(expected_versions.len());
        for (id, expected_ver) in expected_versions {
            let prop = self.proposals.get(&id).expect("verified in pass 1").clone();
            let payload = BusDecisionEventPayload {
                proposal_id: prop.id.clone(),
                status: ProposalStatus::Approved,
                decided_by: actor.id.clone(),
                decided_at: now,
                decision_note: decision_note.clone(),
            };
            let env = EventEnvelope::new(
                prop.company.clone(),
                prop.plant.clone(),
                &actor.id,
                &self.writer_id,
                PROPOSAL_AGGREGATE_TYPE,
                &prop.id,
                EVENT_PROPOSAL_APPROVED,
                serde_json::to_value(&payload)?,
            );
            store.append_expected(PROPOSAL_AGGREGATE_TYPE, &prop.id, expected_ver, &[env])?;

            let updated = self.proposals.get_mut(&id).expect("verified in pass 1");
            updated.status = ProposalStatus::Approved;
            updated.decided_by = Some(actor.id.clone());
            updated.decided_at = Some(now);
            updated.decision_note = decision_note.clone();
            approved.push(updated.clone());
        }

        Ok(approved)
    }

    /// Rejects a `PendingApproval` (or `Draft`) proposal with a mandatory reason (STRICT human-only).
    pub fn reject(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        reason: impl Into<String>,
    ) -> ErpResult<ProposalRecord> {
        require_bus_human_role(actor, "proposal_reject")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_bus_human_authority(actor, &proposal, "proposal_reject")?;

        if !matches!(
            proposal.status,
            ProposalStatus::PendingApproval | ProposalStatus::Draft
        ) {
            return Err(proposal_state_error(&proposal.id, proposal.status));
        }

        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(ErpError::Validation(
                "rejection reason cannot be empty".into(),
            ));
        }

        let persisted = load_proposal_events(store, &proposal.id)?;
        let (persisted_status, _) = inspect_persisted_bus_state(&persisted)?;
        if !matches!(
            persisted_status,
            ProposalStatus::PendingApproval | ProposalStatus::Draft
        ) {
            return Err(proposal_state_error(&proposal.id, persisted_status));
        }

        let now = Utc::now();
        let payload = BusDecisionEventPayload {
            proposal_id: proposal.id.clone(),
            status: ProposalStatus::Rejected,
            decided_by: actor.id.clone(),
            decided_at: now,
            decision_note: Some(reason.clone()),
        };
        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSAL_REJECTED,
            serde_json::to_value(&payload)?,
        );
        store.append_expected(
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            persisted.len() as u64,
            &[env],
        )?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Rejected;
        updated.decided_by = Some(actor.id.clone());
        updated.decided_at = Some(now);
        updated.decision_note = Some(reason);
        Ok(updated.clone())
    }

    /// Idempotently executes an `Approved` proposal using the built-in domain executor.
    ///
    /// Strictly forbids `Role::Agent` & `Role::Auditor` (`ErpError::Unauthorized`) and strictly
    /// blocks double-execution (`ErpError::Validation("proposal already executed")`) via event
    /// replay + optimistic concurrency (`proposal.execution_claimed` -> `proposal.executed`).
    pub fn execute(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
    ) -> ErpResult<ProposalRecord> {
        let writer = self.writer_id.clone();
        self.execute_with(store, proposal_id, actor, |prop| {
            execute_bus_proposal_default(prop, actor, store, &writer)
        })
    }

    /// Idempotently executes an `Approved` proposal directly against a canonical [`TenantDb`]
    /// and optional single-DB [`BooksWorkspace`], committing real Books subledger, `MasterStore`,
    /// `proj_stos`, `proj_ecos`, and `EventStore` mutations.
    pub fn execute_on_tenant(
        &mut self,
        db: &TenantDb,
        ws: Option<&BooksWorkspace>,
        proposal_id: &str,
        actor: &Actor,
        sign_off: ActionSignOff,
    ) -> ErpResult<ProposalRecord> {
        if let Some(prop) = self.proposals.get(proposal_id)
            && ProposalKind::parse(&prop.kind) == Some(ProposalKind::BlockRelease)
            && let Some(so_id) =
                get_opt_str(&prop.payload, &["sales_order_id", "so_id", "order_id"])
            && let Ok(Some(stored)) =
                db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))
        {
            verify_governed_sales_release_authority(
                actor,
                ProposalKind::BlockRelease,
                &prop.payload,
                &prop.company,
                stored.data.delivery_block.as_deref(),
                "proposal_execute",
            )?;
        }
        let writer = self.writer_id.clone();
        self.execute_with(db, proposal_id, actor, |prop| {
            execute_bus_proposal_on_tenant(prop, actor, db, ws, sign_off, &writer)
        })
    }

    /// Idempotently executes an `Approved` proposal using a caller-supplied domain executor.
    pub fn execute_with<F>(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        executor: F,
    ) -> ErpResult<ProposalRecord>
    where
        F: FnOnce(&ProposalRecord) -> ErpResult<Value>,
    {
        require_bus_human_role(actor, "proposal_execute")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_bus_human_authority(actor, &proposal, "proposal_execute")?;

        if proposal.status == ProposalStatus::Executed {
            return Err(ErpError::Validation("proposal already executed".into()));
        }
        if proposal.status != ProposalStatus::Approved {
            return Err(proposal_state_error(&proposal.id, proposal.status));
        }
        if !proposal.verification.as_ref().is_some_and(|v| v.passed) {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be executed without passing deterministic verification",
                proposal.id
            )));
        }

        let persisted = load_proposal_events(store, &proposal.id)?;
        let (persisted_status, in_flight) = inspect_persisted_bus_state(&persisted)?;
        if persisted_status == ProposalStatus::Executed || in_flight {
            return Err(ErpError::Validation("proposal already executed".into()));
        }
        if persisted_status != ProposalStatus::Approved {
            return Err(proposal_state_error(&proposal.id, persisted_status));
        }

        let expected_ver = persisted.len() as u64;
        let claim_payload = BusExecutionClaimedPayload {
            proposal_id: proposal.id.clone(),
            claimed_by: actor.id.clone(),
            claimed_at: Utc::now(),
        };
        let claim_env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSAL_EXECUTION_CLAIMED,
            serde_json::to_value(&claim_payload)?,
        );
        match store.append_expected(
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            expected_ver,
            &[claim_env],
        ) {
            Ok(_) => {}
            Err(ErpError::ConcurrencyConflict { .. }) => {
                return Err(ErpError::Validation("proposal already executed".into()));
            }
            Err(e) => return Err(e),
        }

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            executor(&proposal)
        }));
        let execution_result = match outcome {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                record_bus_execution_failed(
                    store,
                    &proposal,
                    actor,
                    &self.writer_id,
                    &err.to_string(),
                );
                return Err(err);
            }
            Err(panic_payload) => {
                let msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                    format!("proposal executor panicked: {s}")
                } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                    format!("proposal executor panicked: {s}")
                } else {
                    "proposal executor panicked".to_string()
                };
                record_bus_execution_failed(store, &proposal, actor, &self.writer_id, &msg);
                return Err(ErpError::Storage(msg));
            }
        };

        let now = Utc::now();
        let exec_payload = BusExecutedEventPayload {
            proposal_id: proposal.id.clone(),
            status: ProposalStatus::Executed,
            executed_by: actor.id.clone(),
            executed_at: now,
            execution_result: execution_result.clone(),
        };
        let exec_env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSAL_EXECUTED,
            serde_json::to_value(&exec_payload)?,
        );
        store.append_expected(
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            expected_ver + 1,
            &[exec_env],
        )?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Executed;
        updated.executed_by = Some(actor.id.clone());
        updated.executed_at = Some(now);
        updated.execution_result = Some(execution_result);
        Ok(updated.clone())
    }

    pub fn get(&self, proposal_id: &str) -> Option<&ProposalRecord> {
        self.proposals.get(proposal_id)
    }

    pub fn list(&self) -> Vec<ProposalRecord> {
        let mut items: Vec<ProposalRecord> = self.proposals.values().cloned().collect();
        items.sort_by(|a, b| a.proposed_at.cmp(&b.proposed_at).then(a.id.cmp(&b.id)));
        items
    }

    /// Lists proposals filtered by `area`, `status`, and `company`, strictly scoped to `actor`.
    pub fn list_filtered(
        &self,
        actor: &Actor,
        area: Option<WorkspaceArea>,
        status: Option<ProposalStatus>,
        company: Option<&CompanyCode>,
    ) -> Vec<ProposalRecord> {
        self.list()
            .into_iter()
            .filter(|p| actor.can_access_scope(&p.company, p.plant.as_ref()))
            .filter(|p| area.is_none_or(|a| p.area == a))
            .filter(|p| status.is_none_or(|s| p.status == s))
            .filter(|p| company.is_none_or(|c| &p.company == c))
            .collect()
    }

    pub fn summary_for_actor(&self, actor: &Actor, company: Option<&CompanyCode>) -> ProposalBusSummary {
        let mut s = ProposalBusSummary::default();
        for p in self.proposals.values() {
            if !actor.can_access_scope(&p.company, p.plant.as_ref()) {
                continue;
            }
            if let Some(co) = company
                && &p.company != co
            {
                continue;
            }
            s.total += 1;
            match p.status {
                ProposalStatus::Draft => s.draft += 1,
                ProposalStatus::Verified => s.verified += 1,
                ProposalStatus::PendingApproval => s.pending_approval += 1,
                ProposalStatus::Approved => s.approved += 1,
                ProposalStatus::Rejected => s.rejected += 1,
                ProposalStatus::Executed => s.executed += 1,
            }
        }
        s
    }

    /// Queries live proposals from `TenantDb::query_proposals` (atomic `proj_proposals` CQRS view)
    /// and reconciles with [`ProposalBus::replay`] for full typed [`ProposalRecord`] fidelity.
    pub fn list_from_tenant_db(
        db: &TenantDb,
        actor: &Actor,
        company: &CompanyCode,
        area: Option<WorkspaceArea>,
        status: Option<ProposalStatus>,
    ) -> ErpResult<Vec<ProposalRecord>> {
        let status_str = status.map(ProposalStatus::as_str);
        let projected_rows = db.query_proposals(company, status_str)?;
        let replayed = Self::for_tenant(db)?;

        let mut by_id: BTreeMap<String, ProposalRecord> = BTreeMap::new();
        for row in projected_rows {
            if let Some(rec) = replayed.get(&row.proposal_id) {
                if actor.can_access_scope(&rec.company, rec.plant.as_ref())
                    && area.is_none_or(|a| rec.area == a)
                    && status.is_none_or(|s| rec.status == s)
                {
                    by_id.insert(rec.id.clone(), rec.clone());
                }
            } else if let Ok(rec) = serde_json::from_str::<ProposalRecord>(&row.payload_json)
                && rec.kind != "pricing_approval"
                && actor.can_access_scope(&rec.company, rec.plant.as_ref())
                && area.is_none_or(|a| rec.area == a)
                && status.is_none_or(|s| rec.status == s)
            {
                by_id.insert(rec.id.clone(), rec);
            }
        }

        // Also include any matching `ProposalBus` records in `replayed` for this company (e.g. if
        // status filter wasn't projected yet).
        for rec in replayed.list_filtered(actor, area, status, Some(company)) {
            by_id.entry(rec.id.clone()).or_insert(rec);
        }

        let mut out: Vec<ProposalRecord> = by_id.into_values().collect();
        out.sort_by(|a, b| a.proposed_at.cmp(&b.proposed_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }
}

/// Top-level convenience helper matching the idempotent execution contract.
pub fn execute_proposal(
    bus: &mut ProposalBus,
    store: &dyn EventStore,
    proposal_id: &str,
    actor: &Actor,
) -> ErpResult<ProposalRecord> {
    bus.execute(store, proposal_id, actor)
}

fn require_bus_human_role(actor: &Actor, action_label: &str) -> ErpResult<()> {
    if is_agent_only_actor(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (Role::Agent forbidden; human approval required)"),
            company: "*".to_string(),
        });
    }
    if !has_human_decision_role(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!(
                "{action_label} (read-only role cannot approve, reject, or execute proposals)"
            ),
            company: "*".to_string(),
        });
    }
    Ok(())
}

fn verify_bus_human_authority(
    actor: &Actor,
    proposal: &ProposalRecord,
    action_label: &str,
) -> ErpResult<()> {
    require_bus_human_role(actor, action_label)?;

    if !actor.can_access_scope(&proposal.company, proposal.plant.as_ref()) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (out of company/plant scope)"),
            company: proposal.company.to_string(),
        });
    }

    let has_required_role = actor.roles.iter().any(|role| {
        *role != Role::Agent
            && role.permissions().contains(&Permission::WriteDraft)
            && (*role == Role::Admin
                || proposal.required_roles.is_empty()
                || proposal.required_roles.contains(role))
    });
    if !has_required_role {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!(
                "{action_label} (requires one of {:?} or Admin)",
                proposal.required_roles
            ),
            company: proposal.company.to_string(),
        });
    }

    if let Some(kind) = ProposalKind::parse(&proposal.kind) {
        verify_governed_sales_release_authority(
            actor,
            kind,
            &proposal.payload,
            &proposal.company,
            None,
            action_label,
        )?;
    }

    // Enforce cross-entity scope on stock_transfer proposals as well.
    if ProposalKind::parse(&proposal.kind) == Some(ProposalKind::StockTransfer) {
        let from_co = get_opt_str(&proposal.payload, &["from_company", "source_company"])
            .map(CompanyCode::new)
            .unwrap_or_else(|| proposal.company.clone());
        let from_pl = get_opt_str(&proposal.payload, &["from_plant", "source_plant"])
            .map(PlantId::new);
        if !actor.can_access_scope(&from_co, from_pl.as_ref()) {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: format!("{action_label} (out of source plant scope)"),
                company: from_co.to_string(),
            });
        }
    }

    Ok(())
}

pub(crate) fn proposal_state_error(id: &str, status: impl Into<ProposalStatus>) -> ErpError {
    let reason = match status.into() {
        ProposalStatus::Draft => "is still a draft. Submit it for review first",
        ProposalStatus::Verified => "has passed its checks and still needs review",
        ProposalStatus::PendingApproval => "is waiting for approval. Review it in Approvals first",
        ProposalStatus::Approved => "has already been approved",
        ProposalStatus::Rejected => "was rejected. Submit a new proposal to make this change",
        ProposalStatus::Executed => "has already been applied",
    };
    ErpError::Validation(format!("Proposal {id} {reason}."))
}

fn validate_approvable(proposal: &ProposalRecord) -> ErpResult<()> {
    if proposal.status != ProposalStatus::PendingApproval {
        return Err(proposal_state_error(&proposal.id, proposal.status));
    }
    if !proposal.verification.as_ref().is_some_and(|v| v.passed) {
        return Err(ErpError::Validation(format!(
            "Proposal {} failed its checks. Review the failed items before submitting it again.",
            proposal.id
        )));
    }
    Ok(())
}

fn load_proposal_events(store: &dyn EventStore, proposal_id: &str) -> ErpResult<Vec<EventEnvelope>> {
    store.query(&EventFilter {
        aggregate_type: Some(PROPOSAL_AGGREGATE_TYPE.to_string()),
        aggregate_id: Some(proposal_id.to_string()),
        ..Default::default()
    })
}

fn inspect_persisted_bus_state(events: &[EventEnvelope]) -> ErpResult<(ProposalStatus, bool)> {
    let mut status: Option<ProposalStatus> = None;
    let mut in_flight = false;

    for ev in events {
        match ev.event_type.as_str() {
            EVENT_PROPOSAL_CREATED => {
                if status.is_none() {
                    let initial = ev
                        .payload
                        .get("status")
                        .and_then(|v| serde_json::from_value::<ProposalStatus>(v.clone()).ok())
                        .unwrap_or(ProposalStatus::PendingApproval);
                    status = Some(initial);
                }
            }
            EVENT_PROPOSAL_APPROVED => {
                if status == Some(ProposalStatus::PendingApproval) {
                    status = Some(ProposalStatus::Approved);
                }
            }
            EVENT_PROPOSAL_REJECTED => {
                if matches!(
                    status,
                    Some(ProposalStatus::PendingApproval | ProposalStatus::Draft)
                ) {
                    status = Some(ProposalStatus::Rejected);
                }
            }
            EVENT_PROPOSAL_EXECUTION_CLAIMED => {
                in_flight = true;
            }
            EVENT_PROPOSAL_EXECUTION_FAILED => {
                in_flight = false;
            }
            EVENT_PROPOSAL_EXECUTED if status == Some(ProposalStatus::Approved) => {
                status = Some(ProposalStatus::Executed);
                in_flight = false;
            }
            _ => {}
        }
    }

    let st = status.ok_or_else(|| {
        ErpError::NotFound("proposal aggregate has no persisted proposal.created event".into())
    })?;
    Ok((st, in_flight))
}

fn record_bus_execution_failed(
    store: &dyn EventStore,
    proposal: &ProposalRecord,
    actor: &Actor,
    writer_id: &str,
    error: &str,
) {
    let payload = BusExecutionFailedPayload {
        proposal_id: proposal.id.clone(),
        failed_by: actor.id.clone(),
        failed_at: Utc::now(),
        error: error.to_string(),
    };
    if let Ok(val) = serde_json::to_value(&payload) {
        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            writer_id,
            PROPOSAL_AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSAL_EXECUTION_FAILED,
            val,
        );
        let _ = store.append(&[env]);
    }
}

fn parse_currency(val: Option<&str>) -> Currency {
    match val.map(str::trim).unwrap_or("USD").to_ascii_uppercase().as_str() {
        "EUR" => Currency::EUR,
        "MXN" => Currency::MXN,
        "GBP" => Currency::GBP,
        "CAD" => Currency::CAD,
        "JPY" => Currency::JPY,
        "CHF" => Currency::CHF,
        _ => Currency::USD,
    }
}

fn parse_unit(val: Option<&str>) -> Unit {
    val.and_then(|s| Unit::parse(s).ok()).unwrap_or(Unit::Ea)
}

fn parse_date_or_today(val: Option<&str>) -> NaiveDate {
    val.and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
        .unwrap_or_else(|| Utc::now().date_naive())
}

fn human_sign_off_for_actor(actor: &Actor, override_sign_off: Option<ActionSignOff>) -> ActionSignOff {
    if let Some(mut so) = override_sign_off {
        so.confirmed = true;
        if so.actor_id.is_none() {
            so.actor_id = Some(actor.id.clone());
        }
        if so.display_name.is_none() {
            so.display_name = Some(actor.display_name.clone());
        }
        return so;
    }
    let role_str = if actor.roles.contains(&Role::Admin) {
        "admin"
    } else if actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else {
        "owner"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(actor.id.clone()),
        display_name: Some(actor.display_name.clone()),
        role: Some(role_str.to_string()),
    }
}

fn elevated_books_sign_off(actor: &Actor, sign_off: &ActionSignOff) -> ActionSignOff {
    ActionSignOff {
        confirmed: sign_off.confirmed,
        actor_id: sign_off.actor_id.clone().or_else(|| Some(actor.id.clone())),
        display_name: sign_off
            .display_name
            .clone()
            .or_else(|| Some(actor.display_name.clone())),
        role: Some("owner".to_string()),
    }
}

fn is_liability_bank_account(
    bank_acct: &str,
    explicit_type: Option<&str>,
    ws: Option<&BooksWorkspace>,
    db: Option<&TenantDb>,
    company: &CompanyCode,
) -> bool {
    if let Some(ws) = ws
        && let Ok(catalog) = load_accounts_catalog(ws)
        && let Some(acct) = catalog.get(&AccountCode::from(bank_acct))
    {
        return acct.account_type == AccountType::Liability
            || matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::OperatingLoc | AccountRole::LoanPayable
            );
    }
    if let Some(db) = db
        && let Ok(accts) = db.with_reader(|conn| MasterStore::list_accounts(conn, company.as_str(), false))
        && let Some(acct) = accts.into_iter().find(|a| a.code.as_str() == bank_acct)
    {
        return acct.account_type == AccountType::Liability
            || acct.role.as_deref().is_some_and(|r| {
                matches!(
                    r.trim().to_ascii_lowercase().as_str(),
                    "credit_card" | "operating_loc" | "loan_payable"
                )
            });
    }
    if let Some(raw_ty) = explicit_type.map(str::trim).filter(|s| !s.is_empty()) {
        match raw_ty.to_ascii_lowercase().as_str() {
            "liability" | "credit_card" | "cc" | "loc" | "operating_loc" | "loan" => return true,
            "asset" | "checking" | "bank" | "savings" => return false,
            _ => {}
        }
    }
    bank_acct == accounts::CREDIT_CARD || bank_acct.starts_with('2')
}

fn builtin_proposal_tax_zone_rate(zone_upper: &str) -> Option<Decimal> {
    let s = match zone_upper {
        "EXEMPT" | "NONTAXABLE" | "NONE" | "ZERO" | "MO-EXEMPT" | "MO-KANSAS-CITY" | "MO-KC" => {
            "0.00"
        }
        "NE-OMAHA" | "NE-DOUGLAS" => "0.07",
        "NE-LINCOLN" => "0.0725",
        "NE-WAHOO" => "0.075",
        "NE-SARPY" | "NE-BELLEVUE" | "NE-PAPILLION" | "NE-STATE" => "0.055",
        "KS-OVERLAND-PARK" => "0.091",
        "KS-LEAWOOD" | "KS-SHAWNEE" => "0.096",
        "KS-OLATHE" | "KS-LENEXA" => "0.09475",
        "KS-STATE" => "0.065",
        "IA-COUNCIL-BLUFFS" => "0.07",
        "TX-AUSTIN" => "0.0825",
        "CA-LA" => "0.095",
        "IL-CHICAGO" => "0.1025",
        "MI-DETROIT" => "0.06",
        "NY-NYC" => "0.08875",
        _ => return None,
    };
    s.parse::<Decimal>().ok()
}

fn resolve_batch_invoice_tax_rate(
    inv: &BatchInvoiceItemPayload,
    cust: Option<&bomcad_books::ServiceCustomer>,
    prop: Option<&bomcad_books::ServiceProperty>,
    zone_rates: &BTreeMap<String, Decimal>,
) -> (Option<String>, Decimal, String) {
    if cust.is_some_and(|c| c.tax_exempt) {
        return (None, Decimal::ZERO, "Tax-exempt customer".to_string());
    }
    if let Some(explicit_rate) = inv.tax_rate {
        if explicit_rate > Decimal::ZERO {
            let pct = round_ccy_2(explicit_rate * Decimal::from(100));
            return (
                inv.tax_zone.clone(),
                explicit_rate,
                format!("Explicit sales tax ({pct}%)"),
            );
        }
        return (inv.tax_zone.clone(), Decimal::ZERO, "No sales tax charged".to_string());
    }

    let zone = inv
        .tax_zone
        .clone()
        .or_else(|| prop.and_then(|p| p.tax_zone.clone()))
        .or_else(|| cust.and_then(|c| c.default_tax_zone.clone()))
        .map(|z| z.trim().to_string())
        .filter(|z| !z.is_empty());

    if let Some(ref z) = zone {
        let upper = z.to_ascii_uppercase();
        if let Some(&rate) = zone_rates.get(&upper) {
            let pct = round_ccy_2(rate * Decimal::from(100));
            return (Some(z.clone()), rate, format!("Tax zone {z} ({pct}%)"));
        }
        if let Some(rate) = builtin_proposal_tax_zone_rate(&upper) {
            let pct = round_ccy_2(rate * Decimal::from(100));
            return (
                Some(z.clone()),
                rate,
                if rate.is_zero() {
                    format!("Tax zone {z} (exempt)")
                } else {
                    format!("Tax zone {z} ({pct}%)")
                },
            );
        }
    }

    let state = inv
        .ship_to_state
        .as_deref()
        .or_else(|| prop.map(|p| p.state.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let city = inv
        .ship_to_city
        .as_deref()
        .or_else(|| prop.map(|p| p.city.as_str()))
        .map(str::trim)
        .unwrap_or("");
    let postal = inv
        .ship_to_postal_code
        .as_deref()
        .or_else(|| prop.map(|p| p.postal_code.as_str()))
        .map(str::trim)
        .unwrap_or("");

    if let Some(st) = state {
        let is_service = inv.service_description.is_some()
            || inv.property_id.is_some()
            || inv.route_id.is_some()
            || !inv.visit_ids.is_empty();
        if is_service {
            let taxability =
                evaluate_category_taxability(st, TaxableCategory::LawnCareMaintenance, false);
            if !taxability.taxable {
                return (
                    zone.or_else(|| Some(format!("{}-EXEMPT", st.to_ascii_uppercase()))),
                    Decimal::ZERO,
                    taxability
                        .reason
                        .unwrap_or_else(|| format!("Service exempt in {}", st.to_ascii_uppercase())),
                );
            }
        }
        let table = UsRateTable::with_default_hubs();
        let entry = table
            .lookup(st, city, postal)
            .or_else(|| table.state_baseline(st));
        if let Some(rule) = entry {
            let rate = rule.combined_rate();
            let pct = round_ccy_2(rate * Decimal::from(100));
            let label = zone.unwrap_or_else(|| {
                if postal.is_empty() {
                    st.to_ascii_uppercase()
                } else {
                    format!("{}-{}", st.to_ascii_uppercase(), postal)
                }
            });
            return (
                Some(label.clone()),
                rate,
                format!("US sales tax {label} ({pct}%)"),
            );
        }
    }

    (zone, Decimal::ZERO, "No sales tax charged".to_string())
}

fn build_landed_cost_lines(
    est: Option<&LandedCostEstimatePayload>,
    ccy: Currency,
) -> Vec<LandedCostLine> {
    let Some(e) = est else {
        return Vec::new();
    };
    let method = match e
        .method
        .as_deref()
        .map(str::trim)
        .unwrap_or("by_value")
        .to_ascii_lowercase()
        .as_str()
    {
        "by_weight" | "weight" => LandedCostAllocationMethod::ByWeight,
        "by_quantity" | "quantity" => LandedCostAllocationMethod::ByQuantity,
        "equal" => LandedCostAllocationMethod::Equal,
        _ => LandedCostAllocationMethod::ByValue,
    };
    let mut out = Vec::new();
    for (charge_type, desc, amt_opt) in [
        ("freight", "Estimated freight", e.freight),
        ("tariff", "Estimated duty / tariff", e.duty),
        ("brokerage", "Estimated customs brokerage", e.brokerage),
        ("insurance", "Estimated transit insurance", e.insurance),
    ] {
        if let Some(amt) = amt_opt
            && amt > Decimal::ZERO
        {
            out.push(LandedCostLine {
                charge_type: charge_type.to_string(),
                description: desc.to_string(),
                amount: round_ccy_2(amt),
                currency: ccy,
                allocation_method: method,
                vendor_id: None,
            });
        }
    }
    out
}

/// Default domain executor committing real event-sourced mutations into `store` when an approved
/// proposal is executed.
pub fn execute_bus_proposal_default(
    proposal: &ProposalRecord,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<Value> {
    execute_bus_proposal_internal(proposal, actor, store, None, None, None, writer_id)
}

/// Canonical tenant-backed domain executor committing real `BooksWorkspace`, `MasterStore`,
/// `proj_stos`, `proj_ecos`, and `EventStore` mutations directly against `TenantDb`.
pub fn execute_bus_proposal_on_tenant(
    proposal: &ProposalRecord,
    actor: &Actor,
    db: &TenantDb,
    ws: Option<&BooksWorkspace>,
    sign_off: ActionSignOff,
    writer_id: &str,
) -> ErpResult<Value> {
    execute_bus_proposal_internal(
        proposal,
        actor,
        db,
        Some(db),
        ws,
        Some(sign_off),
        writer_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_bus_proposal_internal(
    proposal: &ProposalRecord,
    actor: &Actor,
    store: &dyn EventStore,
    db_opt: Option<&TenantDb>,
    ws_opt: Option<&BooksWorkspace>,
    sign_off_opt: Option<ActionSignOff>,
    writer_id: &str,
) -> ErpResult<Value> {
    let kind = ProposalKind::parse(&proposal.kind).ok_or_else(|| {
        ErpError::Validation(format!("unsupported proposal kind '{}'", proposal.kind))
    })?;
    let p = &proposal.payload;
    let today = Utc::now().date_naive();
    let sign_off = human_sign_off_for_actor(actor, sign_off_opt);

    match kind {
        ProposalKind::Journal => {
            Authorizer::check(actor, Permission::PostJournal, &proposal.company, None)?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::Journal, p)? {
                ProposalPayload::Journal(j) => j,
                _ => unreachable!(),
            };
            let posting_date = parse_date_or_today(parsed.posting_date.as_deref());
            let doc_date = parsed
                .document_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
                .unwrap_or(posting_date);
            let period = if parsed.period_13 {
                FiscalPeriod::new(posting_date.year(), 13)?
            } else {
                FiscalPeriod::from_date(posting_date)
            };
            let fe = FinanceEngine::new(writer_id);
            if fe.period_status(store, &proposal.company, period)? == PeriodStatus::Closed {
                return Err(ErpError::ClosedPeriod {
                    company: proposal.company.to_string(),
                    period: period.key(),
                });
            }
            let ccy = parse_currency(parsed.currency.as_deref());
            let header_dims = parsed.dimensions.as_ref().and_then(parse_dimensions_value);
            let header_cc = parsed
                .cost_center
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(CostCenter::new);
            let header_wbs = parsed
                .wbs
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WbsId::new);
            let default_memo = parsed
                .memo
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.title);

            if parsed.lines.len() < 2 {
                return Err(ErpError::Validation(
                    "journal entry must have at least 2 lines".into(),
                ));
            }
            let mut jl = Vec::with_capacity(parsed.lines.len());
            for line in &parsed.lines {
                let acct = line.account.trim();
                if acct.is_empty() {
                    return Err(ErpError::Validation("journal line missing account".into()));
                }
                let memo = line
                    .memo
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_memo);
                let line_ccy = line
                    .currency
                    .as_deref()
                    .map(|c| parse_currency(Some(c)))
                    .unwrap_or(ccy);
                let mut jline = if line.debit > Decimal::ZERO {
                    JournalLine::debit(acct, line.debit, line_ccy, memo)
                } else {
                    JournalLine::credit(acct, line.credit, line_ccy, memo)
                };
                jline.cost_center = line
                    .cost_center
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(CostCenter::new)
                    .or_else(|| header_cc.clone());
                jline.wbs = line
                    .wbs
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(WbsId::new)
                    .or_else(|| header_wbs.clone());
                jline.partner_company = line
                    .partner_company
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(CompanyCode::new);
                jline.part_id = line
                    .part_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PartId::new);
                jline.lot_id = line
                    .lot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(LotId::new);
                let line_dims = line.dimensions.as_ref().and_then(parse_dimensions_value);
                if let Some(merged) = merge_dimensions(header_dims.clone(), line_dims) {
                    jline = jline.with_dimensions(merged);
                }
                jl.push(jline);
            }
            let je_id = parsed
                .entry_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("JE-{}", proposal.id));
            let entry = JournalEntry {
                id: je_id.clone(),
                company: proposal.company.clone(),
                posting_date,
                document_date: doc_date,
                period,
                reference: parsed
                    .reference
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&proposal.id)
                    .to_string(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: jl,
                posted_by: actor.id.clone(),
            };
            entry.validate_balanced()?;
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "journal",
                &je_id,
                "journal.posted",
                serde_json::to_value(&entry)?,
            );
            let appended = store.append(&[env])?;
            Ok(json!({
                "action": "journal_posted",
                "journal_entry_id": je_id,
                "period": period.key(),
                "period_13": parsed.period_13,
                "line_count": entry.lines.len(),
                "events_appended": appended.len(),
            }))
        }

        ProposalKind::BankCategorizations => {
            Authorizer::check(actor, Permission::PostJournal, &proposal.company, None)?;
            let parsed =
                match ProposalPayload::parse_for_kind(ProposalKind::BankCategorizations, p)? {
                    ProposalPayload::BankCategorizations(b) => b,
                    _ => unreachable!(),
                };
            if parsed.items.is_empty() {
                return Err(ErpError::Validation("missing categorizations array".into()));
            }
            let bank_acct = parsed
                .account_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(accounts::CASH);
            let ccy = parse_currency(parsed.currency.as_deref());
            let is_liability = is_liability_bank_account(
                bank_acct,
                parsed.account_type.as_deref(),
                ws_opt,
                db_opt,
                &proposal.company,
            );

            // Check which statement line IDs already exist in BooksWorkspace so we can call
            // canonical `create_and_match_from_statement` / `create_split_and_match_from_statement`.
            let imported_line_ids: BTreeSet<String> = ws_opt
                .and_then(|ws| list_statement_lines(ws, bank_acct).ok())
                .map(|lines| lines.into_iter().map(|l| l.line_id).collect())
                .unwrap_or_default();

            let books_so = elevated_books_sign_off(actor, &sign_off);
            let mut events = Vec::new();
            let mut matched_ids = Vec::new();
            let mut journal_ids = Vec::new();

            for (idx, item) in parsed.items.iter().enumerate() {
                let line_id = item.line_id.trim();
                if line_id.is_empty() {
                    return Err(ErpError::Validation("missing line_id".into()));
                }
                let memo = item
                    .memo
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&proposal.title);
                let item_dims = item.dimensions.as_ref().and_then(parse_dimensions_value);

                // Path A: Statement line exists in BooksWorkspace -> execute via canonical Books banking engine!
                if let Some(ws) = ws_opt
                    && imported_line_ids.contains(line_id)
                {
                    let match_rec = if !item.splits.is_empty() {
                        let splits: Vec<BankSplitLineInput> = item
                            .splits
                            .iter()
                            .map(|sp| BankSplitLineInput {
                                account_code: sp.account.trim().to_string(),
                                amount: round_ccy_2(sp.amount),
                                memo: sp
                                    .memo
                                    .as_deref()
                                    .map(str::trim)
                                    .unwrap_or("")
                                    .to_string(),
                                dimensions: merge_dimensions(
                                    item_dims.clone(),
                                    sp.dimensions.as_ref().and_then(parse_dimensions_value),
                                ),
                            })
                            .collect();
                        create_split_and_match_from_statement(
                            ws,
                            CreateSplitFromLineRequest {
                                line_id: line_id.to_string(),
                                splits,
                                memo: memo.to_string(),
                                sign_off: books_so.clone(),
                            },
                        )?
                    } else {
                        let cat_acct = item
                            .account_code
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                ErpError::Validation(
                                    "missing category account_code / offset_account".into(),
                                )
                            })?;
                        if let Some(dims) = item_dims {
                            // Use split-and-match with 1 split to preserve DimensionTags on the GL line!
                            let live_amt = list_statement_lines(ws, bank_acct)?
                                .into_iter()
                                .find(|l| l.line_id == line_id)
                                .map(|l| l.amount.abs())
                                .or_else(|| item.amount.map(|d| d.abs()))
                                .unwrap_or(Decimal::ZERO);
                            create_split_and_match_from_statement(
                                ws,
                                CreateSplitFromLineRequest {
                                    line_id: line_id.to_string(),
                                    splits: vec![BankSplitLineInput {
                                        account_code: cat_acct.to_string(),
                                        amount: round_ccy_2(live_amt),
                                        memo: memo.to_string(),
                                        dimensions: Some(dims),
                                    }],
                                    memo: memo.to_string(),
                                    sign_off: books_so.clone(),
                                },
                            )?
                        } else {
                            create_and_match_from_statement(
                                ws,
                                CreateFromLineRequest {
                                    line_id: line_id.to_string(),
                                    category_account: cat_acct.to_string(),
                                    memo: memo.to_string(),
                                    sign_off: books_so.clone(),
                                },
                            )?
                        }
                    };
                    journal_ids.push(match_rec.journal_entry_id);
                    matched_ids.push(match_rec.line_id);
                    continue;
                }

                // Path B: Direct EventStore posting (non-imported statement lines / in-memory tests).
                // Sign rules match `bomcad_books::banking` verbatim:
                // - Asset (e.g. 1100 Checking): +amt => Dr 1100 / Cr Category; -amt => Dr Category / Cr 1100.
                // - Liability (e.g. 2050 Credit Card / 2510 LOC): +charge => Dr Expense / Cr 2050 (increases liability!);
                //   -payment/refund => Dr 2050 / Cr Offset (reduces liability!).
                let date = parse_date_or_today(item.date.as_deref());
                let je_id = format!("JE-CAT-{}-{}", proposal.id, idx + 1);

                let (raw_amt, je_lines) = if !item.splits.is_empty() {
                    let split_sum: Decimal = item.splits.iter().map(|s| round_ccy_2(s.amount)).sum();
                    let signed_amt = item
                        .amount
                        .or(item.split_total)
                        .filter(|a| !a.is_zero())
                        .unwrap_or(split_sum);
                    let abs_amt = round_ccy_2(signed_amt.abs());
                    if abs_amt.is_zero() {
                        return Err(ErpError::Validation(format!(
                            "bank categorization split '{line_id}' amount must be non-zero"
                        )));
                    }
                    let bank_is_debit = if is_liability {
                        signed_amt < Decimal::ZERO
                    } else {
                        signed_amt > Decimal::ZERO
                    };
                    let mut lines = Vec::with_capacity(item.splits.len() + 1);
                    lines.push(if bank_is_debit {
                        JournalLine::debit(bank_acct, abs_amt, ccy, memo)
                    } else {
                        JournalLine::credit(bank_acct, abs_amt, ccy, memo)
                    });
                    let split_sign_flip =
                        split_sum < Decimal::ZERO && round_ccy_2(split_sum.abs()) == abs_amt;
                    let mut check_sum = Decimal::ZERO;
                    for sp in &item.splits {
                        let sacct = sp.account.trim();
                        if sacct.is_empty() {
                            return Err(ErpError::Validation("split line missing account".into()));
                        }
                        let samt = if split_sign_flip {
                            round_ccy_2(-sp.amount)
                        } else {
                            round_ccy_2(sp.amount)
                        };
                        check_sum += samt;
                        let smemo = sp
                            .memo
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(memo);
                        let split_is_debit = if bank_is_debit {
                            samt < Decimal::ZERO
                        } else {
                            samt > Decimal::ZERO
                        };
                        let mut jl = if split_is_debit {
                            JournalLine::debit(sacct, samt.abs(), ccy, smemo)
                        } else {
                            JournalLine::credit(sacct, samt.abs(), ccy, smemo)
                        };
                        let sp_dims = merge_dimensions(
                            item_dims.clone(),
                            sp.dimensions.as_ref().and_then(parse_dimensions_value),
                        );
                        if let Some(d) = sp_dims {
                            jl = jl.with_dimensions(d);
                        }
                        lines.push(jl);
                    }
                    if round_ccy_2(check_sum.abs()) != abs_amt {
                        return Err(ErpError::Validation(format!(
                            "split lines for '{line_id}' sum to {check_sum} != {abs_amt}"
                        )));
                    }
                    (signed_amt, lines)
                } else {
                    let cat_acct = item
                        .account_code
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ErpError::Validation(
                                "missing category account_code / offset_account".into(),
                            )
                        })?;
                    let signed_amt = item.amount.unwrap_or(Decimal::ZERO);
                    let mut lines = Vec::new();
                    if !signed_amt.is_zero() {
                        let abs_amt = round_ccy_2(signed_amt.abs());
                        let bank_is_debit = if is_liability {
                            signed_amt < Decimal::ZERO
                        } else {
                            signed_amt > Decimal::ZERO
                        };
                        let (mut dr_line, mut cr_line) = if bank_is_debit {
                            (
                                JournalLine::debit(bank_acct, abs_amt, ccy, memo),
                                JournalLine::credit(cat_acct, abs_amt, ccy, memo),
                            )
                        } else {
                            (
                                JournalLine::debit(cat_acct, abs_amt, ccy, memo),
                                JournalLine::credit(bank_acct, abs_amt, ccy, memo),
                            )
                        };
                        if let Some(d) = item_dims {
                            if bank_is_debit {
                                cr_line = cr_line.with_dimensions(d);
                            } else {
                                dr_line = dr_line.with_dimensions(d);
                            }
                        }
                        lines.push(dr_line);
                        lines.push(cr_line);
                    }
                    (signed_amt, lines)
                };

                if !je_lines.is_empty() {
                    let entry = JournalEntry {
                        id: je_id.clone(),
                        company: proposal.company.clone(),
                        posting_date: date,
                        document_date: date,
                        period: FiscalPeriod::from_date(date),
                        reference: line_id.to_string(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: je_lines,
                        posted_by: actor.id.clone(),
                    };
                    entry.validate_balanced()?;
                    events.push(EventEnvelope::new(
                        proposal.company.clone(),
                        None,
                        &actor.id,
                        writer_id,
                        "journal",
                        &je_id,
                        "journal.posted",
                        serde_json::to_value(&entry)?,
                    ));
                    journal_ids.push(je_id.clone());
                }
                events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    None,
                    &actor.id,
                    writer_id,
                    "books_statement_match",
                    line_id,
                    "books.statement_line_matched",
                    json!({
                        "line_id": line_id,
                        "account_code": bank_acct,
                        "journal_entry_id": je_id,
                        "matched_signed_impact": round_ccy_2(raw_amt).to_string(),
                        "created_new_journal": !raw_amt.is_zero(),
                    }),
                ));
                matched_ids.push(line_id.to_string());
            }

            let target_store: &dyn EventStore = match ws_opt {
                Some(ws) => ws.store(),
                None => store,
            };
            let appended_count = if events.is_empty() {
                0
            } else {
                target_store.append(&events)?.len()
            };
            Ok(json!({
                "action": "bank_categorizations_posted",
                "account_code": bank_acct,
                "is_liability_account": is_liability,
                "categorized_count": matched_ids.len(),
                "line_ids": matched_ids,
                "journal_entry_ids": journal_ids,
                "events_appended": appended_count,
            }))
        }

        ProposalKind::VendorBill => {
            Authorizer::check(actor, Permission::PostInvoice, &proposal.company, None)?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::VendorBill, p)? {
                ProposalPayload::VendorBill(b) => b,
                _ => unreachable!(),
            };
            let vendor_id = parsed
                .vendor_id
                .as_deref()
                .or(parsed.vendor_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ErpError::Validation("vendor_bill missing vendor".into()))?;
            let vendor_name = parsed
                .vendor_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(vendor_id);
            let bill_id = parsed
                .bill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("BILL-{}", proposal.id));
            let ccy = parse_currency(parsed.currency.as_deref());
            let bill_date = parse_date_or_today(parsed.date.as_deref());
            let due_date = parsed
                .due_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
                .unwrap_or_else(|| bill_date + chrono::Duration::days(30));
            let header_dims = parsed.dimensions.as_ref().and_then(parse_dimensions_value);

            if parsed.lines.is_empty() {
                return Err(ErpError::Validation("vendor_bill missing lines".into()));
            }

            // Default account resolution when a line omits `account_code` (e.g. 3-way matched PO invoice).
            let default_acct = if parsed.receipt_id.is_some() || parsed.po_id.is_some() {
                accounts::GR_IR_CLEARING
            } else {
                accounts::OFFICE_SHOP_SUPPLIES
            };

            let mut bill_lines: Vec<BillLineInput> = Vec::with_capacity(parsed.lines.len());
            let mut total = Decimal::ZERO;
            for line in &parsed.lines {
                // CRITICAL: NEVER multiply qty * amount when amount/line_total is already extended!
                let ext = line.resolved_line_total()?;
                let acct = line
                    .account_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_acct);
                let memo = line
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&proposal.title);
                let line_dims = merge_dimensions(
                    header_dims.clone(),
                    line.dimensions.as_ref().and_then(parse_dimensions_value),
                );
                bill_lines.push(BillLineInput {
                    account_code: acct.to_string(),
                    amount: ext,
                    memo: memo.to_string(),
                    dimensions: line_dims,
                });
                total = total
                    .checked_add(ext)
                    .ok_or_else(|| ErpError::Validation("vendor_bill total overflow".into()))?;
            }
            if total <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "vendor_bill total must be positive, got {total}"
                )));
            }

            // Path A: Canonical BooksWorkspace execution -> records real BooksBill + balanced GL!
            if let Some(ws) = ws_opt {
                let catalog = load_accounts_catalog(ws)?;
                let fallback_exp = catalog
                    .values()
                    .find(|a| a.active && a.account_type == AccountType::Expense)
                    .map(|a| a.code.as_str().to_string())
                    .unwrap_or_else(|| accounts::OFFICE_SHOP_SUPPLIES.to_string());
                for bl in &mut bill_lines {
                    if !catalog.contains_key(&AccountCode::from(bl.account_code.as_str())) {
                        bl.account_code = fallback_exp.clone();
                    }
                }
                let recorded = record_vendor_bill(
                    ws,
                    RecordBillV2Request {
                        bill_id: bill_id.clone(),
                        date: bill_date,
                        due_date: Some(due_date),
                        vendor_id: vendor_id.to_string(),
                        vendor_name: vendor_name.to_string(),
                        printed_reference: parsed
                            .printed_reference
                            .clone()
                            .unwrap_or_else(|| bill_id.clone()),
                        receipt_id: parsed.receipt_id.clone(),
                        offset_account: None,
                        description: parsed
                            .notes
                            .clone()
                            .unwrap_or_else(|| proposal.title.clone()),
                        amount: Some(total),
                        lines: bill_lines,
                        dimensions: header_dims,
                        final_receipt_match: false,
                        attachment_id: None,
                        sign_off: elevated_books_sign_off(actor, &sign_off),
                    },
                )?;
                return Ok(json!({
                    "action": "vendor_bill_posted",
                    "bill_id": recorded.bill_id,
                    "internal_bill_id": recorded.internal_bill_id,
                    "journal_entry_id": recorded.journal_entry_id,
                    "vendor_id": recorded.vendor_id,
                    "total": recorded.amount.to_string(),
                    "currency": ccy.as_str(),
                }));
            }

            // Path B: Direct EventStore execution (in-memory / non-workspace callers).
            let mut je_lines = Vec::with_capacity(bill_lines.len() + 1);
            for bl in &bill_lines {
                let mut jl = if bl.amount >= Decimal::ZERO {
                    JournalLine::debit(bl.account_code.as_str(), bl.amount, ccy, bl.memo.as_str())
                } else {
                    JournalLine::credit(
                        bl.account_code.as_str(),
                        bl.amount.abs(),
                        ccy,
                        bl.memo.as_str(),
                    )
                };
                if let Some(ref dims) = bl.dimensions {
                    jl = jl.with_dimensions(dims.clone());
                }
                je_lines.push(jl);
            }
            je_lines.push(JournalLine::credit(
                accounts::ACCOUNTS_PAYABLE,
                total,
                ccy,
                format!("AP bill {bill_id} ({vendor_id})"),
            ));
            let je_id = format!("JE-{bill_id}");
            let entry = JournalEntry {
                id: je_id.clone(),
                company: proposal.company.clone(),
                posting_date: bill_date,
                document_date: bill_date,
                period: FiscalPeriod::from_date(bill_date),
                reference: bill_id.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            entry.validate_balanced()?;
            let internal_id = format!("{vendor_id}::{bill_id}");
            let offset_acct = bill_lines[0].account_code.clone();
            let ev_bill = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "ap",
                &internal_id,
                "ap.invoice_posted",
                json!({
                    "invoice_id": internal_id,
                    "vendor_id": vendor_id,
                    "date": bill_date.to_string(),
                    "due_date": due_date.to_string(),
                    "total_amount": total.to_string(),
                    "currency": ccy.as_str(),
                    "journal_entry_id": je_id,
                }),
            );
            let ev_books_bill = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "books_bill",
                &internal_id,
                "books.bill_recorded",
                json!({
                    "internal_bill_id": internal_id,
                    "bill_id": bill_id,
                    "vendor_id": vendor_id,
                    "vendor_name": vendor_name,
                    "printed_reference": parsed.printed_reference.clone().unwrap_or_else(|| bill_id.clone()),
                    "date": bill_date.to_string(),
                    "due_date": due_date.to_string(),
                    "receipt_id": parsed.receipt_id,
                    "offset_account": offset_acct,
                    "description": parsed.notes.clone().unwrap_or_else(|| proposal.title.clone()),
                    "amount": total.to_string(),
                    "journal_entry_id": je_id,
                    "attachment_id": Value::Null,
                    "lines": bill_lines,
                }),
            );
            let ev_je = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "journal",
                &je_id,
                "journal.posted",
                serde_json::to_value(&entry)?,
            );
            let appended = store.append(&[ev_bill, ev_books_bill, ev_je])?;
            Ok(json!({
                "action": "vendor_bill_posted",
                "bill_id": bill_id,
                "internal_bill_id": internal_id,
                "journal_entry_id": je_id,
                "vendor_id": vendor_id,
                "total": total.to_string(),
                "currency": ccy.as_str(),
                "events_appended": appended.len(),
            }))
        }

        ProposalKind::Quote => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::Quote, p)? {
                ProposalPayload::Quote(q) => q,
                _ => unreachable!(),
            };
            let quote_id = parsed
                .quote_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("QT-{}", proposal.id));
            let customer_id = parsed
                .customer_id
                .as_deref()
                .or(parsed.customer_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("UNKNOWN");
            let customer_name = parsed
                .customer_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(customer_id);
            let ccy = parse_currency(parsed.currency.as_deref());
            let quote_date = parse_date_or_today(parsed.date.as_deref());
            let valid_until = parsed
                .valid_until
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
                .unwrap_or_else(|| quote_date + chrono::Duration::days(30));
            let is_qty_breaks = parsed.is_qty_breaks();
            let rows = parsed.effective_rows();
            if rows.is_empty() {
                return Err(ErpError::Validation("quote requires at least one line or tier".into()));
            }
            let header_setup = parsed.setup_fee.unwrap_or(Decimal::ZERO);

            let inv_lines_v2: Vec<InvoiceLineV2> = rows
                .iter()
                .enumerate()
                .map(|(idx, r)| {
                    let label = r
                        .option_label
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            is_qty_breaks.then(|| format!("Qty {}", r.quantity.normalize()))
                        });
                    let desc = r
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            if let Some(ref l) = label {
                                l.clone()
                            } else {
                                format!("Line {}", idx + 1)
                            }
                        });
                    InvoiceLineV2 {
                        part_id: r
                            .part_id
                            .clone()
                            .or_else(|| parsed.part_id.clone())
                            .unwrap_or_default(),
                        description: desc,
                        quantity: r.quantity,
                        unit_price: r.unit_price,
                        is_service: r.is_service,
                        revenue_account: r.revenue_account.clone(),
                        deduction_expense_account: None,
                        dimensions: None,
                        option_label: label,
                    }
                })
                .collect();

            // Distinct tier rows for qty_breaks — NEVER sum mutually exclusive tiers!
            let tier_summaries: Vec<Value> = rows
                .iter()
                .enumerate()
                .map(|(idx, r)| {
                    let ext = round_ccy_2(r.quantity * r.unit_price);
                    let row_setup = round_ccy_2(r.setup_fee.unwrap_or(header_setup));
                    let tier_total = round_ccy_2(ext + row_setup);
                    let label = r
                        .option_label
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("Qty {}", r.quantity.normalize()));
                    json!({
                        "option_index": idx,
                        "option_label": label,
                        "quantity": r.quantity.normalize().to_string(),
                        "unit_price": r.unit_price.normalize().to_string(),
                        "setup_fee": row_setup.to_string(),
                        "extended_total": ext.to_string(),
                        "tier_total": tier_total.to_string(),
                        "lead_time": r.lead_time,
                    })
                })
                .collect();

            let (standard_subtotal, standard_total, estimate_mode) = if is_qty_breaks {
                (None, None, EstimateMode::QtyBreaks)
            } else {
                let sub: Decimal = rows
                    .iter()
                    .map(|r| round_ccy_2(r.quantity * r.unit_price))
                    .sum();
                let tax = round_ccy_2(parsed.estimated_tax.unwrap_or(Decimal::ZERO));
                let tot = round_ccy_2(sub + round_ccy_2(header_setup) + tax);
                (Some(sub), Some(tot), EstimateMode::Standard)
            };

            if let Some(ws) = ws_opt {
                let _est = create_estimate(
                    ws,
                    CreateEstimateV2Request {
                        estimate_id: quote_id.clone(),
                        date: quote_date,
                        valid_until: Some(valid_until),
                        customer_id: customer_id.to_string(),
                        customer_name: customer_name.to_string(),
                        mode: estimate_mode,
                        lines: inv_lines_v2.clone(),
                        estimated_tax: parsed.estimated_tax,
                        customer_document: None,
                        sign_off: elevated_books_sign_off(actor, &sign_off),
                    },
                )?;
            } else {
                let basic_lines: Vec<InvoiceLineInput> =
                    inv_lines_v2.iter().map(InvoiceLineV2::to_basic).collect();
                let option_totals: Vec<EstimateOptionTotal> = if is_qty_breaks {
                    inv_lines_v2
                        .iter()
                        .enumerate()
                        .map(|(idx, l)| EstimateOptionTotal {
                            option_index: idx,
                            option_label: l
                                .option_label
                                .clone()
                                .unwrap_or_else(|| format!("Qty {}", l.quantity.normalize())),
                            quantity: l.quantity,
                            unit_price: l.unit_price,
                            extended_total: round_ccy_2(l.quantity * l.unit_price),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let est = BooksEstimate {
                    estimate_id: quote_id.clone(),
                    date: quote_date,
                    valid_until,
                    customer_id: customer_id.to_string(),
                    customer_name: customer_name.to_string(),
                    lines: basic_lines,
                    subtotal: standard_subtotal.unwrap_or(Decimal::ZERO),
                    estimated_tax: round_ccy_2(parsed.estimated_tax.unwrap_or(Decimal::ZERO)),
                    total: standard_total.unwrap_or(Decimal::ZERO),
                    status: "open".to_string(),
                    customer_document: None,
                    converted_invoice_id: None,
                    mode: estimate_mode,
                    converted_invoice_ids: Vec::new(),
                    line_details: inv_lines_v2.clone(),
                    option_totals,
                };
                let ev_est = EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "books_estimate",
                    &quote_id,
                    "books.estimate_created",
                    serde_json::to_value(&est)?,
                );
                store.append(&[ev_est])?;
            }

            let quote_event_payload = json!({
                "id": quote_id,
                "customer_id": customer_id,
                "customer_name": customer_name,
                "date": quote_date.to_string(),
                "valid_until": valid_until.to_string(),
                "mode": if is_qty_breaks { "qty_breaks" } else { "standard" },
                "setup_fee": round_ccy_2(header_setup).to_string(),
                "total_amount": standard_total.map(|d| d.to_string()),
                "currency": ccy.as_str(),
                "lines": inv_lines_v2,
                "tiers": if is_qty_breaks { Value::Array(tier_summaries.clone()) } else { Value::Null },
            });
            let ev = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "quote",
                &quote_id,
                "quote.created",
                quote_event_payload,
            );
            store.append(&[ev])?;
            Ok(json!({
                "action": "quote_created",
                "quote_id": quote_id,
                "customer_id": customer_id,
                "mode": if is_qty_breaks { "qty_breaks" } else { "standard" },
                "setup_fee": round_ccy_2(header_setup).to_string(),
                "total": standard_total.map(|d| d.to_string()),
                "option_totals": if is_qty_breaks { Value::Array(tier_summaries) } else { json!([]) },
                "currency": ccy.as_str(),
            }))
        }

        ProposalKind::BatchInvoices => {
            Authorizer::check(actor, Permission::PostInvoice, &proposal.company, None)?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::BatchInvoices, p)? {
                ProposalPayload::BatchInvoices(b) => b,
                _ => unreachable!(),
            };
            let ccy = parse_currency(parsed.currency.as_deref());
            let inv_date = parse_date_or_today(parsed.billing_date.as_deref());
            let default_due_date = parsed
                .due_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());
            let batch_id = parsed
                .batch_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("BATCH-{}", proposal.id));

            let mut zone_rates: BTreeMap<String, Decimal> = BTreeMap::new();
            for (k, v) in &parsed.tax_zone_rates {
                if let Some(d) = parse_dec_value(v) {
                    zone_rates.insert(k.trim().to_ascii_uppercase(), d);
                }
            }

            // Sub-case A: No explicit `invoices` array; delegate directly to `bomcad_books::run_batch_invoicing`!
            if parsed.invoices.is_empty() {
                if let Some(ws) = ws_opt {
                    let mode = match parsed
                        .mode
                        .as_deref()
                        .unwrap_or("completed_visits")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "recurring_due" => BatchInvoicingMode::RecurringDue,
                        _ => BatchInvoicingMode::CompletedVisits,
                    };
                    let filter_ids = if !parsed.visit_ids.is_empty() {
                        parsed.visit_ids.clone()
                    } else {
                        parsed.customer_ids.clone()
                    };
                    let res = run_batch_invoicing(
                        ws,
                        BatchInvoicingRequest {
                            batch_id: batch_id.clone(),
                            mode,
                            invoice_date: inv_date,
                            through_date: parsed
                                .through_date
                                .as_deref()
                                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()),
                            filter_ids,
                            tax_zone_rates: zone_rates,
                            invoice_prefix: None,
                            sign_off: elevated_books_sign_off(actor, &sign_off),
                        },
                    )?;
                    let inv_ids: Vec<String> =
                        res.invoices.iter().map(|i| i.invoice_id.clone()).collect();
                    return Ok(json!({
                        "action": "batch_invoices_posted",
                        "batch_id": res.batch_id,
                        "invoice_ids": inv_ids,
                        "invoice_count": res.invoice_count,
                        "billed_visit_count": res.billed_visit_count,
                        "total_subtotal": res.total_subtotal.to_string(),
                        "total_tax": res.total_tax.to_string(),
                        "total_grand_total": res.total_grand_total.to_string(),
                    }));
                }

                let ev = EventEnvelope::new(
                    proposal.company.clone(),
                    None,
                    &actor.id,
                    writer_id,
                    "ar",
                    &batch_id,
                    "ar.batch_invoiced",
                    p.clone(),
                );
                let appended = store.append(&[ev])?;
                return Ok(json!({
                    "action": "batch_invoices_posted",
                    "batch_id": batch_id,
                    "invoice_ids": vec![batch_id],
                    "events_appended": appended.len(),
                }));
            }

            // Sub-case B: Explicit `invoices` array (e.g. `propose_batch_invoices`) -> real Books invoices + tax + visit billing!
            let customers_by_id: BTreeMap<String, bomcad_books::ServiceCustomer> = ws_opt
                .and_then(|ws| list_service_customers(ws).ok())
                .map(|cs| cs.into_iter().map(|c| (c.customer_id.clone(), c)).collect())
                .unwrap_or_default();
            let catalog_opt = ws_opt.and_then(|ws| load_accounts_catalog(ws).ok());

            let books_so = elevated_books_sign_off(actor, &sign_off);
            let mut created_ids = Vec::with_capacity(parsed.invoices.len());
            let mut billed_visit_ids: Vec<String> = Vec::new();
            let mut total_subtotal = Decimal::ZERO;
            let mut total_tax = Decimal::ZERO;
            let mut total_grand = Decimal::ZERO;
            let mut extra_events: Vec<EventEnvelope> = Vec::new();

            for (idx, inv) in parsed.invoices.iter().enumerate() {
                let inv_id = inv
                    .invoice_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("INV-{}-{:03}", proposal.id, idx + 1));
                let customer_id = inv
                    .customer_id
                    .as_deref()
                    .or(inv.customer_name.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("UNKNOWN");
                let cust_rec = customers_by_id.get(customer_id);
                let customer_name = inv
                    .customer_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| cust_rec.map(|c| c.name.as_str()))
                    .unwrap_or(customer_id);
                let prop_rec = cust_rec.and_then(|c| {
                    inv.property_id
                        .as_deref()
                        .and_then(|pid| c.properties.iter().find(|pr| pr.property_id == pid))
                        .or_else(|| c.properties.first())
                });

                let mut base_dims = inv.dimensions.as_ref().and_then(parse_dimensions_value);
                if let Some(ref pid) = inv.property_id
                    && !pid.trim().is_empty()
                {
                    let d = base_dims.get_or_insert_with(DimensionTags::new);
                    if d.property_id.is_none() {
                        d.property_id = Some(pid.trim().to_string());
                    }
                }
                if let Some(ref rid) = inv.route_id
                    && !rid.trim().is_empty()
                {
                    let d = base_dims.get_or_insert_with(DimensionTags::new);
                    d.custom
                        .entry("route_id".to_string())
                        .or_insert_with(|| rid.trim().to_string());
                }

                let is_service_inv = inv.service_description.is_some()
                    || inv.property_id.is_some()
                    || inv.route_id.is_some()
                    || !inv.visit_ids.is_empty();

                let preferred_rev = inv
                    .revenue_account
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| cust_rec.map(|c| c.default_revenue_account.as_str()))
                    .unwrap_or(if is_service_inv {
                        accounts::SERVICE_REVENUE
                    } else {
                        accounts::PRODUCT_REVENUE
                    });
                let resolved_rev = if let Some(ref catalog) = catalog_opt {
                    if catalog.contains_key(&AccountCode::from(preferred_rev)) {
                        preferred_rev.to_string()
                    } else if catalog.contains_key(&AccountCode::from(accounts::SERVICE_REVENUE))
                        && is_service_inv
                    {
                        accounts::SERVICE_REVENUE.to_string()
                    } else if catalog.contains_key(&AccountCode::from(accounts::PRODUCT_REVENUE)) {
                        accounts::PRODUCT_REVENUE.to_string()
                    } else {
                        catalog
                            .values()
                            .find(|a| a.active && a.account_type == AccountType::Revenue)
                            .map(|a| a.code.as_str().to_string())
                            .unwrap_or_else(|| accounts::PRODUCT_REVENUE.to_string())
                    }
                } else {
                    preferred_rev.to_string()
                };

                let mut inv_lines: Vec<InvoiceLineV2> = Vec::new();
                let mut subtotal = Decimal::ZERO;
                if !inv.lines.is_empty() {
                    for l in &inv.lines {
                        let qty = l.quantity.unwrap_or(Decimal::ONE);
                        let (eff_qty, eff_up, ext) = if let Some(lt) = l.line_total {
                            let ext_r = round_ccy_2(lt);
                            let up = if qty > Decimal::ZERO {
                                ext_r / qty
                            } else {
                                ext_r
                            };
                            (qty, up, ext_r)
                        } else {
                            let up = l.unit_price.unwrap_or(Decimal::ZERO);
                            let ext_r = round_ccy_2(qty * up);
                            (qty, up, ext_r)
                        };
                        subtotal += ext;
                        let l_dims = merge_dimensions(
                            base_dims.clone(),
                            l.dimensions.as_ref().and_then(parse_dimensions_value),
                        );
                        inv_lines.push(InvoiceLineV2 {
                            part_id: l
                                .part_id
                                .clone()
                                .or_else(|| inv.property_id.clone())
                                .unwrap_or_default(),
                            description: l
                                .description
                                .clone()
                                .unwrap_or_else(|| format!("Invoice {inv_id} line")),
                            quantity: eff_qty,
                            unit_price: eff_up,
                            is_service: l.is_service || is_service_inv,
                            revenue_account: l
                                .revenue_account
                                .clone()
                                .or_else(|| Some(resolved_rev.clone())),
                            deduction_expense_account: None,
                            dimensions: l_dims,
                            option_label: None,
                        });
                    }
                } else {
                    let qty = inv.quantity.unwrap_or(Decimal::ONE);
                    let (eff_qty, eff_up, ext) = if let Some(lt) = inv.line_total {
                        let ext_r = round_ccy_2(lt);
                        let up = inv
                            .unit_price
                            .filter(|u| round_ccy_2(qty * *u) == ext_r)
                            .unwrap_or_else(|| if qty > Decimal::ZERO { ext_r / qty } else { ext_r });
                        (qty, up, ext_r)
                    } else if let Some(up) = inv.unit_price {
                        (qty, up, round_ccy_2(qty * up))
                    } else {
                        return Err(ErpError::Validation(format!(
                            "batch invoice '{inv_id}' requires positive line_total, lines, or unit_price"
                        )));
                    };
                    if ext <= Decimal::ZERO {
                        return Err(ErpError::Validation(format!(
                            "batch invoice '{inv_id}' subtotal must be positive, got {ext}"
                        )));
                    }
                    subtotal = ext;
                    inv_lines.push(InvoiceLineV2 {
                        part_id: inv.property_id.clone().unwrap_or_default(),
                        description: inv
                            .service_description
                            .clone()
                            .unwrap_or_else(|| format!("Service invoice {inv_id}")),
                        quantity: eff_qty,
                        unit_price: eff_up,
                        is_service: is_service_inv,
                        revenue_account: Some(resolved_rev.clone()),
                        deduction_expense_account: None,
                        dimensions: base_dims.clone(),
                        option_label: None,
                    });
                }

                let (tax_amount, tax_note) = if let Some(explicit_tax) = inv.tax_amount {
                    (
                        round_ccy_2(explicit_tax),
                        "Explicit sales tax".to_string(),
                    )
                } else {
                    let (_zone, rate, note) =
                        resolve_batch_invoice_tax_rate(inv, cust_rec, prop_rec, &zone_rates);
                    (round_ccy_2(subtotal * rate), note)
                };
                let grand_total = round_ccy_2(subtotal + tax_amount);
                let due_date = default_due_date.unwrap_or_else(|| {
                    let terms = cust_rec.map(|c| c.payment_terms_days as i64).unwrap_or(15);
                    inv_date + chrono::Duration::days(terms)
                });

                if let Some(ws) = ws_opt {
                    let created = create_customer_invoice_v3(
                        ws,
                        CreateInvoiceV3Request {
                            invoice_id: inv_id.clone(),
                            date: inv_date,
                            due_date: Some(due_date),
                            customer_id: customer_id.to_string(),
                            customer_name: customer_name.to_string(),
                            shipment_id: None,
                            estimate_id: None,
                            selected_option_index: None,
                            customer_po: None,
                            revenue_account: Some(resolved_rev.clone()),
                            lines: inv_lines,
                            dimensions: base_dims,
                            tax_amount: Some(tax_amount),
                            tax_note,
                            ship_to_street: prop_rec.map(|pr| pr.street.clone()),
                            ship_to_city: inv
                                .ship_to_city
                                .clone()
                                .or_else(|| prop_rec.map(|pr| pr.city.clone())),
                            ship_to_state: inv
                                .ship_to_state
                                .clone()
                                .or_else(|| prop_rec.map(|pr| pr.state.clone())),
                            ship_to_postal_code: inv
                                .ship_to_postal_code
                                .clone()
                                .or_else(|| prop_rec.map(|pr| pr.postal_code.clone())),
                            ship_to_country: Some("US".to_string()),
                            marketplace_facilitator: false,
                            auto_calculate_tax: false,
                            item_category: None,
                            exemption_certificate_id: None,
                            nexus_states: Vec::new(),
                            payment_link_url: None,
                            sign_off: books_so.clone(),
                        },
                    )?;
                    for vid in &inv.visit_ids {
                        let clean_vid = vid.trim();
                        if !clean_vid.is_empty() {
                            extra_events.push(EventEnvelope::new(
                                proposal.company.clone(),
                                None,
                                &actor.id,
                                writer_id,
                                "books_route_visit",
                                clean_vid,
                                "books.route_visit_billed",
                                json!({
                                    "visit_id": clean_vid,
                                    "invoice_id": created.invoice_id,
                                    "batch_id": batch_id,
                                }),
                            ));
                            billed_visit_ids.push(clean_vid.to_string());
                        }
                    }
                    created_ids.push(created.invoice_id);
                    total_subtotal += created.subtotal;
                    total_tax += created.tax_amount;
                    total_grand += created.grand_total;
                } else {
                    let je_id = format!("JE-{inv_id}");
                    let mut je_lines = vec![JournalLine::debit(
                        accounts::ACCOUNTS_RECEIVABLE,
                        grand_total,
                        ccy,
                        format!("AR invoice {inv_id}"),
                    )];
                    let mut rev_jl = JournalLine::credit(
                        resolved_rev.as_str(),
                        subtotal,
                        ccy,
                        format!("Revenue {inv_id}"),
                    );
                    if let Some(ref d) = base_dims {
                        rev_jl = rev_jl.with_dimensions(d.clone());
                    }
                    je_lines.push(rev_jl);
                    if tax_amount > Decimal::ZERO {
                        je_lines.push(JournalLine::credit(
                            accounts::TAX_PAYABLE,
                            tax_amount,
                            ccy,
                            format!("Sales tax {inv_id}: {tax_note}"),
                        ));
                    }
                    let entry = JournalEntry {
                        id: je_id.clone(),
                        company: proposal.company.clone(),
                        posting_date: inv_date,
                        document_date: inv_date,
                        period: FiscalPeriod::from_date(inv_date),
                        reference: inv_id.clone(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: je_lines,
                        posted_by: actor.id.clone(),
                    };
                    entry.validate_balanced()?;
                    let basic_lines: Vec<InvoiceLineInput> =
                        inv_lines.iter().map(InvoiceLineV2::to_basic).collect();
                    extra_events.push(EventEnvelope::new(
                        proposal.company.clone(),
                        None,
                        &actor.id,
                        writer_id,
                        "ar",
                        &inv_id,
                        "ar.invoice_posted",
                        json!({
                            "invoice_id": inv_id,
                            "customer_id": customer_id,
                            "date": inv_date.to_string(),
                            "due_date": due_date.to_string(),
                            "subtotal": subtotal.to_string(),
                            "tax_amount": tax_amount.to_string(),
                            "grand_total": grand_total.to_string(),
                            "currency": ccy.as_str(),
                            "journal_entry_id": je_id,
                        }),
                    ));
                    extra_events.push(EventEnvelope::new(
                        proposal.company.clone(),
                        None,
                        &actor.id,
                        writer_id,
                        "books_invoice",
                        &inv_id,
                        "books.invoice_recorded",
                        json!({
                            "invoice_id": inv_id,
                            "date": inv_date.to_string(),
                            "due_date": due_date.to_string(),
                            "customer_id": customer_id,
                            "customer_name": customer_name,
                            "revenue_account": resolved_rev,
                            "lines": basic_lines,
                            "line_details": inv_lines,
                            "subtotal": subtotal.to_string(),
                            "tax_amount": tax_amount.to_string(),
                            "tax_note": tax_note,
                            "grand_total": grand_total.to_string(),
                            "journal_entry_id": je_id,
                        }),
                    ));
                    extra_events.push(EventEnvelope::new(
                        proposal.company.clone(),
                        None,
                        &actor.id,
                        writer_id,
                        "journal",
                        &je_id,
                        "journal.posted",
                        serde_json::to_value(&entry)?,
                    ));
                    for vid in &inv.visit_ids {
                        let clean_vid = vid.trim();
                        if !clean_vid.is_empty() {
                            extra_events.push(EventEnvelope::new(
                                proposal.company.clone(),
                                None,
                                &actor.id,
                                writer_id,
                                "books_route_visit",
                                clean_vid,
                                "books.route_visit_billed",
                                json!({
                                    "visit_id": clean_vid,
                                    "invoice_id": inv_id,
                                    "batch_id": batch_id,
                                }),
                            ));
                            billed_visit_ids.push(clean_vid.to_string());
                        }
                    }
                    created_ids.push(inv_id);
                    total_subtotal += subtotal;
                    total_tax += tax_amount;
                    total_grand += grand_total;
                }
            }

            let target_store: &dyn EventStore = match ws_opt {
                Some(ws) => ws.store(),
                None => store,
            };
            let appended_count = if extra_events.is_empty() {
                0
            } else {
                target_store.append(&extra_events)?.len()
            };
            Ok(json!({
                "action": "batch_invoices_posted",
                "batch_id": batch_id,
                "billing_date": inv_date.to_string(),
                "invoice_ids": created_ids,
                "invoice_count": created_ids.len(),
                "billed_visit_ids": billed_visit_ids,
                "billed_visit_count": billed_visit_ids.len(),
                "total_subtotal": total_subtotal.to_string(),
                "total_tax": total_tax.to_string(),
                "total_grand_total": total_grand.to_string(),
                "events_appended": appended_count,
            }))
        }

        ProposalKind::Build => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::Build, p)? {
                ProposalPayload::Build(b) => b,
                _ => unreachable!(),
            };
            let build_id = parsed
                .work_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("BLD-{}", proposal.id));
            let finished_part = parsed.finished_part.trim();
            if finished_part.is_empty() {
                return Err(ErpError::Validation("build missing finished_part".into()));
            }
            let units = parsed.units;
            if units <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "build units must be positive, got {units}"
                )));
            }
            let build_date = parse_date_or_today(parsed.date.as_deref());
            let revision = parsed
                .revision
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("R1")
                .to_string();
            let labor_cost = parsed
                .labor_cost
                .or_else(|| parsed.conversion_costs.as_ref().and_then(|c| c.labor_cost));
            let overhead_cost = parsed
                .overhead_cost
                .or_else(|| parsed.conversion_costs.as_ref().and_then(|c| c.overhead_cost));
            let outside_process_cost = parsed.outside_process_cost.or_else(|| {
                parsed
                    .conversion_costs
                    .as_ref()
                    .and_then(|c| c.outside_process_cost)
            });
            let scrap_qty = parsed.scrap_qty;

            let mut build_components: Vec<BuildComponentInput> =
                Vec::with_capacity(parsed.components.len());
            for c in &parsed.components {
                let qpu = c.resolved_qty_per_unit(units)?;
                build_components.push(BuildComponentInput {
                    part_id: c.part_id.trim().to_string(),
                    lot_id: c
                        .lot_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    qty_per_unit: qpu,
                    unit: c.unit.as_deref().and_then(|u| Unit::parse(u).ok()),
                });
            }
            if build_components.is_empty()
                && let Some(ref cp) = parsed.component_part
                && !cp.trim().is_empty()
            {
                build_components.push(BuildComponentInput {
                    part_id: cp.trim().to_string(),
                    lot_id: parsed.component_lot.clone(),
                    qty_per_unit: parsed.component_qty_per_unit.unwrap_or(Decimal::ONE),
                    unit: None,
                });
            }

            // Path A: Call REAL `bomcad_books::builds_sales::record_build` whenever BooksWorkspace
            // is available AND components aren't exclusively staged in a non-MAIN custom plant.
            if let Some(ws) = ws_opt {
                let cur_ledger = StockLedger::project(ws.store(), ws.company())?;
                let use_non_main_plant = !build_components.is_empty()
                    && build_components.iter().all(|c| {
                        let main_qty: Decimal = cur_ledger
                            .non_zero_positions()
                            .filter(|pos| {
                                pos.key.part_id.as_str() == c.part_id
                                    && pos.key.plant.as_str() == bomcad_books::DEFAULT_PLANT
                                    && pos.key.bucket == StockBucket::Unrestricted
                            })
                            .map(|pos| pos.on_hand)
                            .sum();
                        let other_qty: Decimal = cur_ledger
                            .non_zero_positions()
                            .filter(|pos| {
                                pos.key.part_id.as_str() == c.part_id
                                    && pos.key.plant.as_str() != bomcad_books::DEFAULT_PLANT
                                    && pos.key.bucket == StockBucket::Unrestricted
                            })
                            .map(|pos| pos.on_hand)
                            .sum();
                        main_qty < (units + scrap_qty.unwrap_or(Decimal::ZERO)) * c.qty_per_unit
                            && other_qty >= (units + scrap_qty.unwrap_or(Decimal::ZERO)) * c.qty_per_unit
                    });

                if !build_components.is_empty() && !use_non_main_plant {
                    let req = RecordBuildV2Request {
                        work_order_id: build_id.clone(),
                        date: build_date,
                        component_part: parsed.component_part.clone().unwrap_or_default(),
                        component_lot: parsed.component_lot.clone().unwrap_or_default(),
                        components: build_components,
                        finished_part: finished_part.to_string(),
                        revision,
                        units,
                        component_qty_per_unit: parsed
                            .component_qty_per_unit
                            .unwrap_or(Decimal::ONE),
                        serials: parsed.serials.clone(),
                        labor_cost,
                        overhead_cost,
                        outside_process_cost,
                        scrap_qty,
                        sign_off: elevated_books_sign_off(actor, &sign_off),
                    };
                    let rec = record_build(ws, req)?;
                    return Ok(json!({
                        "action": "build_recorded",
                        "build_id": rec.work_order_id,
                        "work_order_id": rec.work_order_id,
                        "finished_part": rec.finished_part,
                        "part_id": rec.finished_part,
                        "revision": rec.revision,
                        "quantity": rec.units_built.to_string(),
                        "serials": rec.serials,
                        "total_material_cost": rec.total_material_cost.to_string(),
                        "total_build_cost": rec.total_build_cost.to_string(),
                        "actual_unit_cost": rec.actual_unit_cost.to_string(),
                        "issue_journal_ids": rec.all_issue_journal_ids,
                        "receipt_journal_ids": rec.receipt_journal_ids,
                    }));
                }
            }

            // Path B: Real FIFO `LedgerService` build + `books.build_recorded` (ZERO dead `wo.build_recorded` stub!)
            // Handles raw `&dyn EventStore` callers AND builds whose raw stock was received at a custom plant/sloc.
            let target_store: &dyn EventStore = match ws_opt {
                Some(ws) => ws.store(),
                None => store,
            };
            let ccy = ws_opt.map(BooksWorkspace::currency).unwrap_or(Currency::USD);
            let units_usize: usize = units
                .normalize()
                .to_string()
                .parse()
                .map_err(|_| {
                    ErpError::Validation("serialized build units must be a positive integer".into())
                })?;
            let serials: Vec<String> = if parsed.serials.is_empty() {
                (1..=units_usize)
                    .map(|i| format!("{build_id}-{i:02}"))
                    .collect()
            } else {
                if parsed.serials.len() != units_usize {
                    return Err(ErpError::Validation(format!(
                        "serial count ({}) must match build units ({units_usize})",
                        parsed.serials.len()
                    )));
                }
                parsed.serials.clone()
            };

            let ledger_snap = StockLedger::project(target_store, &proposal.company)?;
            let fg_part = PartId::new(finished_part);
            let mut policy = LedgerPolicy::new(ccy)
                .with_writer(writer_id)
                .with_part(PartValuationConfig::new(
                    fg_part.clone(),
                    Unit::Ea,
                    ValuationMethod::Fifo,
                    InventoryClass::FinishedGoods,
                    ccy,
                ));

            let scrap = scrap_qty.unwrap_or(Decimal::ZERO);
            let started_units = units + scrap;
            let mut total_material_cost = Decimal::ZERO;
            let mut built_components = Vec::with_capacity(build_components.len());
            let mut all_issue_je_ids = Vec::new();
            let mut fg_plant = proposal
                .plant
                .clone()
                .unwrap_or_else(|| PlantId::new(bomcad_books::DEFAULT_PLANT));
            let mut fg_sloc = StorageLocation::new(bomcad_books::DEFAULT_STORAGE_LOCATION);

            for comp in &build_components {
                let comp_part = PartId::new(comp.part_id.as_str());
                let pos_match = ledger_snap
                    .non_zero_positions()
                    .find(|pos| {
                        pos.key.part_id == comp_part
                            && pos.key.bucket == StockBucket::Unrestricted
                            && pos.on_hand >= started_units * comp.qty_per_unit
                    })
                    .or_else(|| {
                        ledger_snap.non_zero_positions().find(|pos| {
                            pos.key.part_id == comp_part
                                && pos.key.bucket == StockBucket::Unrestricted
                        })
                    });
                let (comp_plant, comp_sloc, comp_unit) = match pos_match {
                    Some(pos) => (
                        pos.key.plant.clone(),
                        pos.key.storage_location.clone(),
                        comp.unit.unwrap_or(pos.base_unit),
                    ),
                    None => (
                        fg_plant.clone(),
                        fg_sloc.clone(),
                        comp.unit.unwrap_or(Unit::Ea),
                    ),
                };
                if proposal.plant.is_none() {
                    fg_plant = comp_plant.clone();
                    fg_sloc = comp_sloc.clone();
                }
                policy.register_part(PartValuationConfig::new(
                    comp_part.clone(),
                    comp_unit,
                    ValuationMethod::Fifo,
                    InventoryClass::Raw,
                    ccy,
                ));
                let total_comp_qty = started_units * comp.qty_per_unit;
                let mut issue_req = MovementRequest::goods_issue_to_order(
                    proposal.company.clone(),
                    comp_plant,
                    comp_sloc,
                    comp_part.clone(),
                    Qty::new(total_comp_qty, comp_unit),
                    build_date,
                    &build_id,
                );
                issue_req.lot_id = comp.lot_id.as_deref().map(LotId::new);
                let issue_res = LedgerService::post_movement(target_store, actor, &policy, issue_req)?;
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
                    lot_id: comp.lot_id.as_deref().map(LotId::new),
                    qty_per_unit: comp.qty_per_unit,
                    total_qty_issued: total_comp_qty,
                    unit: comp_unit,
                    material_cost: mat_cost,
                    issue_journal_id: je_id,
                });
            }

            let labor = round_ccy_2(labor_cost.unwrap_or(Decimal::ZERO));
            let overhead = round_ccy_2(overhead_cost.unwrap_or(Decimal::ZERO));
            let outside = round_ccy_2(outside_process_cost.unwrap_or(Decimal::ZERO));
            let conversion = labor + overhead + outside;
            let total_build_cost = round_ccy_2(total_material_cost + conversion);
            let actual_unit_cost = if units > Decimal::ZERO {
                (total_build_cost / units).round_dp(6)
            } else {
                Decimal::ZERO
            };

            let mut receipt_je_ids = Vec::with_capacity(serials.len());
            let mut allocated_so_far = Decimal::ZERO;
            for (idx, sn) in serials.iter().enumerate() {
                let unit_val = if idx + 1 == serials.len() {
                    (total_build_cost - allocated_so_far).max(Decimal::ZERO)
                } else {
                    let v = round_ccy_2(total_build_cost / units);
                    allocated_so_far += v;
                    v
                };
                let mut rcpt = MovementRequest::goods_receipt_from_order(
                    proposal.company.clone(),
                    fg_plant.clone(),
                    fg_sloc.clone(),
                    fg_part.clone(),
                    Qty::each(1),
                    unit_val,
                    build_date,
                    format!("{build_id}:{sn}"),
                );
                rcpt.serial_no = Some(SerialNo::new(sn.clone()));
                let res = LedgerService::post_movement(target_store, actor, &policy, rcpt)?;
                if let Some(j) = res.journal_entry {
                    receipt_je_ids.push(j.id);
                }
            }

            let primary_comp = built_components
                .first()
                .map(|c| c.part_id.clone())
                .unwrap_or_else(|| PartId::new(""));
            let primary_lot = built_components
                .first()
                .and_then(|c| c.lot_id.clone())
                .unwrap_or_else(|| LotId::new(""));
            let primary_qpu = built_components
                .first()
                .map(|c| c.qty_per_unit)
                .unwrap_or(Decimal::ONE);
            let build_record = BooksBuildRecord {
                work_order_id: build_id.clone(),
                date: build_date,
                component_part: primary_comp,
                component_lot: primary_lot,
                finished_part: fg_part.clone(),
                revision: revision.clone(),
                units_built: units,
                component_qty_per_unit: primary_qpu,
                serials: serials.clone(),
                total_material_cost,
                actual_unit_cost,
                issue_journal_id: all_issue_je_ids.first().cloned().unwrap_or_default(),
                receipt_journal_ids: receipt_je_ids.clone(),
                components: built_components,
                labor_cost: labor,
                overhead_cost: overhead,
                outside_process_cost: outside,
                scrap_qty: scrap,
                scrap_cost: Decimal::ZERO,
                total_build_cost,
                all_issue_journal_ids: all_issue_je_ids.clone(),
            };
            let ev = EventEnvelope::new(
                proposal.company.clone(),
                Some(fg_plant),
                &actor.id,
                writer_id,
                "books_build",
                &build_id,
                "books.build_recorded",
                serde_json::to_value(&build_record)?,
            );
            target_store.append(&[ev])?;
            Ok(json!({
                "action": "build_recorded",
                "build_id": build_id,
                "work_order_id": build_id,
                "finished_part": finished_part,
                "part_id": finished_part,
                "revision": revision,
                "quantity": units.to_string(),
                "serials": serials,
                "total_material_cost": total_material_cost.to_string(),
                "total_build_cost": total_build_cost.to_string(),
                "actual_unit_cost": actual_unit_cost.to_string(),
                "issue_journal_ids": all_issue_je_ids,
                "receipt_journal_ids": receipt_je_ids,
            }))
        }

        ProposalKind::PurchaseOrder => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::PurchaseOrder, p)? {
                ProposalPayload::PurchaseOrder(po) => po,
                _ => unreachable!(),
            };
            let plant = proposal
                .plant
                .clone()
                .or_else(|| {
                    parsed
                        .plant
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PlantId::new)
                })
                .unwrap_or_else(|| PlantId::new(format!("{}-01", proposal.company.as_str())));
            let vendor_id_str = parsed.vendor_id.trim();
            if vendor_id_str.is_empty() {
                return Err(ErpError::Validation("purchase_order missing vendor_id".into()));
            }
            let vendor_id = VendorId::new(vendor_id_str);
            let vendor_name = parsed
                .vendor_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(vendor_id_str);
            let po_id = parsed
                .po_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("PO-{}", proposal.id));
            let ccy = parse_currency(parsed.currency.as_deref());
            let func_ccy = parsed
                .functional_currency
                .as_deref()
                .map(|c| parse_currency(Some(c)))
                .unwrap_or(ccy);
            let fx = parsed.fx_rate_to_functional.unwrap_or(Decimal::ONE);
            let order_date = parse_date_or_today(parsed.date.as_deref());
            let header_expected = parsed
                .expected_delivery
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());

            let normalized_lines: Vec<PurchaseOrderLinePayload> = if !parsed.lines.is_empty() {
                parsed.lines.clone()
            } else {
                let pid = parsed
                    .part_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ErpError::Validation("PO missing part_id".into()))?;
                let qty = parsed.quantity.unwrap_or(Decimal::ZERO);
                let cost = parsed.unit_cost_6dp.unwrap_or(Decimal::ZERO);
                vec![PurchaseOrderLinePayload {
                    part_id: pid.to_string(),
                    description: parsed.description.clone(),
                    quantity: qty,
                    unit_cost_6dp: cost,
                    unit: parsed.unit.clone(),
                    expected_delivery: parsed.expected_delivery.clone(),
                    wbs: parsed.wbs.clone(),
                    target_storage_location: None,
                    require_mtr_cert: false,
                }]
            };

            let po_lines: Vec<PoLine> = normalized_lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let pid = l.part_id.trim();
                    if pid.is_empty() {
                        return Err(ErpError::Validation("PO line missing part_id".into()));
                    }
                    let line_due = l
                        .expected_delivery
                        .as_deref()
                        .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
                        .or(header_expected);
                    let wbs_id = l
                        .wbs
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(WbsId::new);
                    Ok(PoLine {
                        line_no: (i + 1) as u32,
                        part_id: PartId::new(pid),
                        description: l
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(pid)
                            .to_string(),
                        ordered_qty: l.quantity,
                        received_qty: Decimal::ZERO,
                        invoiced_qty: Decimal::ZERO,
                        unit: parse_unit(l.unit.as_deref()),
                        unit_price: l.unit_cost_6dp,
                        weight_kg_per_unit: None,
                        wbs_id,
                        expected_delivery: line_due,
                    })
                })
                .collect::<ErpResult<Vec<_>>>()?;

            // 1. If BooksWorkspace is mounted, also create the Books PO (`books.po_created`) FIRST
            //    so `books.po.list` / `books.po.receive` stay unified, while `po.drafted` below
            //    sets the authoritative plant & expected_date in `proj_purchase_orders`.
            if let Some(ws) = ws_opt {
                let books_lines: Vec<PoLineInput> = po_lines
                    .iter()
                    .map(|l| PoLineInput {
                        part_id: l.part_id.as_str().to_string(),
                        description: l.description.clone(),
                        quantity: l.ordered_qty,
                        unit_cost: l.unit_price,
                        unit: l.unit,
                        line_no: Some(l.line_no),
                    })
                    .collect();
                let _ = create_purchase_order(
                    ws,
                    CreatePoV2Request {
                        po_id: po_id.clone(),
                        date: order_date,
                        vendor_id: vendor_id_str.to_string(),
                        vendor_name: vendor_name.to_string(),
                        part_id: String::new(),
                        description: parsed
                            .notes
                            .clone()
                            .unwrap_or_else(|| proposal.title.clone()),
                        quantity: None,
                        unit_price: None,
                        unit: None,
                        lines: books_lines,
                        sign_off: elevated_books_sign_off(actor, &sign_off),
                    },
                )?;
            }

            // 2. Emit canonical `bomcad-procure` `po.drafted` (+ `po.approved` when authorized).
            let mut po = PurchaseOrder::draft(
                po_id.clone(),
                proposal.company.clone(),
                plant.clone(),
                vendor_id.clone(),
                ccy,
                func_ccy,
                fx,
                None,
                po_lines.clone(),
                actor,
                store,
                writer_id,
            )?;
            let mut po_approved = false;
            if actor.has_permission(Permission::ApprovePo)
                && po.approve(actor, store, writer_id).is_ok()
            {
                po_approved = true;
            }

            // 3. Persist real `PurchaseOrderRecord` into `MasterStore` (`Status::Issued`) so MD04,
            //    MasterDataView, and `/procure/landed-cost` immediately see the PO!
            let mut master_persisted = false;
            if let Some(db) = db_opt {
                let master_lines: Vec<PoLineRecord> = normalized_lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| PoLineRecord {
                        line_no: (i + 1) as u32,
                        item_id: PartId::new(l.part_id.trim()),
                        description: l
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(l.part_id.trim())
                            .to_string(),
                        unit_cost: l.unit_cost_6dp,
                        unit: parse_unit(l.unit.as_deref()),
                        qty_ordered: l.quantity,
                        qty_received: Decimal::ZERO,
                        require_mtr_cert: l.require_mtr_cert,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: None,
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: None,
                    })
                    .collect();
                let master_po = PurchaseOrderRecord {
                    id: po.id.clone(),
                    company: proposal.company.clone(),
                    plant_id: plant.clone(),
                    vendor_id: vendor_id.clone(),
                    order_date,
                    expected_date: header_expected
                        .or_else(|| po.lines.iter().filter_map(|l| l.expected_delivery).min()),
                    currency: ccy,
                    is_subcontract: parsed.is_subcontract,
                    parent_wo_id: parsed.parent_wo_id.clone(),
                    status: PurchaseOrderStatus::Issued,
                    lines: master_lines,
                    landed_cost_charges: build_landed_cost_lines(
                        parsed.landed_cost_estimate.as_ref(),
                        ccy,
                    ),
                    required_date: None,
                    vendor_confirmed_date: None,
                    vendor_ack_status: None,
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                };
                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    match MasterStore::get::<PurchaseOrderRecord>(tx, &master_po.id)? {
                        Some(existing) => {
                            MasterStore::update(tx, &master_po, existing.version)?;
                        }
                        None => {
                            MasterStore::create(tx, &master_po)?;
                        }
                    }
                    Ok(())
                })?;
                master_persisted = true;
            }

            let total_amt: Decimal = po
                .lines
                .iter()
                .map(|l| l.ordered_qty * l.unit_price)
                .sum();
            Ok(json!({
                "action": if master_persisted || po_approved {
                    "purchase_order_issued"
                } else {
                    "purchase_order_drafted"
                },
                "po_id": po.id,
                "vendor_id": vendor_id,
                "plant": plant,
                "status": if master_persisted { "issued" } else if po_approved { "approved" } else { "draft" },
                "expected_delivery": header_expected.map(|d| d.to_string()),
                "line_count": po.lines.len(),
                "estimated_total": Money::new(total_amt, ccy).rounded(),
                "master_store_persisted": master_persisted,
            }))
        }

        ProposalKind::StockTransfer => {
            let from_co = get_opt_str(p, &["from_company", "source_company"])
                .map(CompanyCode::new)
                .unwrap_or_else(|| proposal.company.clone());
            let to_co = get_opt_str(p, &["to_company", "target_company"])
                .map(CompanyCode::new)
                .unwrap_or_else(|| proposal.company.clone());
            let from_pl = PlantId::new(
                get_opt_str(p, &["from_plant", "source_plant"])
                    .ok_or_else(|| ErpError::Validation("stock_transfer missing from_plant".into()))?,
            );
            let to_pl = PlantId::new(
                get_opt_str(p, &["to_plant", "target_plant"])
                    .or_else(|| proposal.plant.as_ref().map(PlantId::as_str))
                    .ok_or_else(|| ErpError::Validation("stock_transfer missing to_plant".into()))?,
            );
            Authorizer::check(actor, Permission::WriteDraft, &from_co, Some(&from_pl))?;
            Authorizer::check(actor, Permission::WriteDraft, &to_co, Some(&to_pl))?;
            let sto_id = get_opt_str(p, &["sto_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("STO-{}", proposal.id));
            let part_id = get_opt_str(p, &["part_id", "item_id"])
                .ok_or_else(|| ErpError::Validation("stock_transfer missing part_id".into()))?;
            let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
            let from_sloc = StorageLocation::new(
                get_opt_str(p, &["from_storage_location"]).unwrap_or("FG01"),
            );
            let to_sloc = StorageLocation::new(
                get_opt_str(p, &["to_storage_location"]).unwrap_or("RAW1"),
            );
            let mut due_date = get_opt_str(p, &["due_date", "expected_delivery", "arrival_date"]).map(ToOwned::to_owned);
            let expected_seq = db_opt.map(EventStore::latest_seq).transpose()?;
            if let Some(db) = db_opt {
                let stock = bomcad_ops::service::transfers::plant_stock_report(
                    db, actor, &from_co, Some(part_id.to_owned()),
                ).map_err(|err| ErpError::Validation(err.to_string()))?;
                if from_co == to_co {
                    let offset = p["utc_offset_minutes"].as_i64().and_then(|m| i16::try_from(m).ok());
                    let ship_day = bomcad_erp_core::calendar::business_date(Utc::now(), offset);
                    let requested = due_date.as_deref().map(str::parse::<NaiveDate>).transpose()
                        .map_err(|_| ErpError::Validation("Enter a valid transfer arrival date.".into()))?;
                    let arrival = stock.check_request(
                        part_id, (from_pl.as_str(), to_pl.as_str()), qty, ship_day, requested, None,
                    ).map_err(ErpError::Validation)?;
                    due_date = Some(arrival.to_string());
                } else {
                    stock.stock(part_id, from_pl.as_str())
                        .check_transfer(from_pl.as_str(), part_id, qty, Decimal::ZERO)
                        .map_err(ErpError::Validation)?;
                }
            }
            let segment = get_opt_str(p, &["segment"]).map(ToOwned::to_owned);

            let mut result = json!({
                "action": "stock_transfer_created",
                "sto_id": sto_id,
                "from_company": from_co,
                "from_plant": from_pl,
                "from_storage_location": from_sloc,
                "to_company": to_co,
                "to_plant": to_pl,
                "to_storage_location": to_sloc,
                "part_id": part_id,
                "quantity": qty.to_string(),
                "due_date": due_date,
                "segment": segment,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sto",
                &sto_id,
                EVENT_STO_CREATED,
                result.clone(),
            );
            let mut persisted_sto = false;
            if let Some(db) = db_opt {
                let row = StoRow {
                    sto_id: sto_id.clone(),
                    company: proposal.company.clone(),
                    supplying_plant: from_pl.as_str().to_string(),
                    receiving_plant: to_pl.as_str().to_string(),
                    part_id: part_id.to_string(),
                    qty_ordered_str: qty.normalize().to_string(),
                    qty_in_transit_str: "0".to_string(),
                    qty_received_str: "0".to_string(),
                    due_date: due_date.clone(),
                    status: "open".to_string(),
                    segment: segment.clone(),
                    payload_json: serde_json::to_string(&result)
                        .unwrap_or_else(|_| "{}".to_string()),
                    updated_seq: 0,
                    updated_at: Utc::now().to_rfc3339(),
                };
                db.with_writer_tx(|tx| bomcad_ops::service::transfers::save_transfer(tx, env, row, expected_seq))?;
                persisted_sto = true;
            } else {
                store.append(&[env])?;
            }
            if let Some(obj) = result.as_object_mut() {
                obj.insert("proj_sto_persisted".to_string(), json!(persisted_sto));
            }
            Ok(result)
        }

        ProposalKind::BomSubstitute => {
            Authorizer::check(
                actor,
                Permission::ApproveEco,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let parent = get_opt_str(p, &["parent_part_id", "parent_item_id"])
                .ok_or_else(|| ErpError::Validation("bom_substitute missing parent_part_id".into()))?;
            let orig = get_opt_str(p, &["original_part_id", "replaces_part_id"])
                .ok_or_else(|| ErpError::Validation("bom_substitute missing original_part_id".into()))?;
            let sub = get_opt_str(p, &["substitute_part_id", "new_part_id"])
                .ok_or_else(|| ErpError::Validation("bom_substitute missing substitute_part_id".into()))?;
            let qty_per = get_opt_dec(p, &["qty_per"]).unwrap_or(Decimal::ONE);
            let mut result = json!({
                "action": "bom_substitute_swapped",
                "parent_part_id": parent,
                "original_part_id": orig,
                "substitute_part_id": sub,
                "qty_per": qty_per.to_string(),
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "bom",
                parent,
                EVENT_BOM_SUBSTITUTE_SWAPPED,
                result.clone(),
            );
            store.append(&[env])?;

            if let Some(db) = db_opt {
                let mut updated_boms = 0usize;
                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    let page = MasterStore::list::<BomRecord>(
                        tx,
                        &ListQuery {
                            company: Some(proposal.company.as_str().to_string()),
                            include_archived: false,
                            limit: Some(500),
                            ..Default::default()
                        },
                    )?;
                    for item in page.items {
                        let mut bom = item.data;
                        if bom.parent_item_id.as_str() != parent {
                            continue;
                        }
                        if let Some(ref pl) = proposal.plant
                            && &bom.plant_id != pl
                        {
                            continue;
                        }
                        let mut changed = false;
                        for line in &mut bom.lines {
                            if line.component_item_id.as_str() == orig {
                                line.component_item_id = PartId::new(sub);
                                if get_opt_dec(p, &["qty_per"]).is_some() {
                                    line.qty_per = qty_per;
                                }
                                changed = true;
                            }
                        }
                        if changed {
                            MasterStore::update(tx, &bom, item.version)?;
                            updated_boms += 1;
                        }
                    }
                    Ok(())
                })?;
                if let Some(obj) = result.as_object_mut() {
                    obj.insert("master_boms_updated".to_string(), json!(updated_boms));
                }
            }
            Ok(result)
        }

        ProposalKind::InvoiceThreeWayBlock => {
            let invoice_id = get_opt_str(p, &["invoice_id"])
                .ok_or_else(|| ErpError::Validation("missing invoice_id".into()))?;
            let result = json!({
                "action": "ap_invoice_blocked",
                "invoice_id": invoice_id,
                "status": "blocked_pending_vendor_resolution",
                "details": p,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "ap_invoice",
                invoice_id,
                EVENT_AP_INVOICE_BLOCKED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }

        ProposalKind::SapRepair => {
            Authorizer::check(
                actor,
                Permission::ManageMasterData,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::SapRepair, p)? {
                ProposalPayload::SapRepair(r) => r,
                _ => unreachable!(),
            };
            let agg_id = parsed
                .record_key
                .as_deref()
                .or(parsed.part_id.as_deref())
                .unwrap_or(&proposal.id)
                .to_string();
            let action_lower = parsed
                .action
                .as_deref()
                .or(parsed.anomaly_code.as_deref())
                .unwrap_or("")
                .to_ascii_lowercase();

            let mut master_records_mutated = 0usize;
            let mut stos_created: Vec<String> = Vec::new();
            let mut domain_events: Vec<EventEnvelope> = Vec::new();

            // 1. UoM standardization mutation in MasterStore (`ItemRecord` + `BomRecord`)
            if let Some(ref std_uom_raw) = parsed.standardized_uom
                && let Ok(std_unit) = Unit::parse(std_uom_raw)
            {
                let target_part = parsed
                    .part_id
                    .as_deref()
                    .or(parsed.record_key.as_deref())
                    .unwrap_or("");
                if let Some(db) = db_opt
                    && !target_part.is_empty()
                {
                    db.with_writer_tx(|tx| {
                        MasterStore::init_schema(tx)?;
                        if let Some(se) = MasterStore::get::<ItemRecord>(tx, target_part)? {
                            let mut item = se.data;
                            item.base_unit = std_unit;
                            MasterStore::update(tx, &item, se.version)?;
                            master_records_mutated += 1;
                        }
                        let boms = MasterStore::list::<BomRecord>(
                            tx,
                            &ListQuery {
                                company: Some(proposal.company.as_str().to_string()),
                                include_archived: false,
                                limit: Some(500),
                                ..Default::default()
                            },
                        )?;
                        for b in boms.items {
                            if let Some(ref bid) = parsed.bom_id
                                && b.data.id != *bid
                            {
                                continue;
                            }
                            let mut bom = b.data;
                            let mut changed = false;
                            for line in &mut bom.lines {
                                if line.component_item_id.as_str() == target_part {
                                    line.unit = std_unit;
                                    changed = true;
                                }
                            }
                            if changed {
                                MasterStore::update(tx, &bom, b.version)?;
                                master_records_mutated += 1;
                            }
                        }
                        Ok(())
                    })?;
                }
                domain_events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "sap_master_data",
                    &agg_id,
                    EVENT_SAP_UOM_STANDARDIZED,
                    p.clone(),
                ));
            }

            // 2. Break circular BOM edge in MasterStore (`BomRecord`)
            if let (Some(edge_parent), Some(edge_child)) =
                (parsed.edge_parent.as_deref(), parsed.edge_child.as_deref())
            {
                if let Some(db) = db_opt {
                    db.with_writer_tx(|tx| {
                        MasterStore::init_schema(tx)?;
                        let boms = MasterStore::list::<BomRecord>(
                            tx,
                            &ListQuery {
                                company: Some(proposal.company.as_str().to_string()),
                                include_archived: false,
                                limit: Some(500),
                                ..Default::default()
                            },
                        )?;
                        for b in boms.items {
                            if b.data.parent_item_id.as_str() != edge_parent {
                                continue;
                            }
                            if let Some(ref bid) = parsed.bom_id
                                && b.data.id != *bid
                            {
                                continue;
                            }
                            let mut bom = b.data;
                            let before = bom.lines.len();
                            bom.lines
                                .retain(|l| l.component_item_id.as_str() != edge_child);
                            if bom.lines.len() < before {
                                MasterStore::update(tx, &bom, b.version)?;
                                master_records_mutated += 1;
                            }
                        }
                        Ok(())
                    })?;
                }
                domain_events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "sap_bom",
                    format!("{edge_parent}->{edge_child}"),
                    EVENT_SAP_BOM_CYCLE_BROKEN,
                    p.clone(),
                ));
            }

            // 3. Intercompany price alignment in MasterStore (`PurchaseOrderRecord` / `ItemRecord`)
            if let Some(target_price) = parsed.target_unit_price {
                if let Some(db) = db_opt {
                    db.with_writer_tx(|tx| {
                        MasterStore::init_schema(tx)?;
                        if let Some(ref po_doc) = parsed.b1_po_doc_num
                            && let Some(se) = MasterStore::get::<PurchaseOrderRecord>(tx, po_doc)?
                        {
                            let mut po = se.data;
                            let mut changed = false;
                            for line in &mut po.lines {
                                if parsed
                                    .part_id
                                    .as_deref()
                                    .is_none_or(|pid| line.item_id.as_str() == pid)
                                {
                                    line.unit_cost = target_price;
                                    changed = true;
                                }
                            }
                            if changed {
                                MasterStore::update(tx, &po, se.version)?;
                                master_records_mutated += 1;
                            }
                        } else if let Some(ref pid) = parsed.part_id
                            && let Some(se) = MasterStore::get::<ItemRecord>(tx, pid)?
                        {
                            let mut item = se.data;
                            item.standard_unit_cost_6dp = target_price;
                            MasterStore::update(tx, &item, se.version)?;
                            master_records_mutated += 1;
                        }
                        Ok(())
                    })?;
                }
                domain_events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "sap_intercompany",
                    &agg_id,
                    EVENT_SAP_IC_PRICE_ALIGNED,
                    p.clone(),
                ));
            }

            // 4. B1 Stockout rescue legs -> persist real `proj_stos` rows!
            if !parsed.legs.is_empty() {
                for (i, leg) in parsed.legs.iter().enumerate() {
                    let sto_id = format!("STO-SAP-{}-{}", proposal.id, i + 1);
                    let from_pl = get_opt_str(leg, &["from_plant"]).unwrap_or("DE-01");
                    let to_pl = get_opt_str(leg, &["to_plant"])
                        .or_else(|| proposal.plant.as_ref().map(PlantId::as_str))
                        .unwrap_or("MX-01");
                    let part = parsed
                        .part_id
                        .as_deref()
                        .or_else(|| get_opt_str(p, &["canonical_part_id"]))
                        .unwrap_or("UNKNOWN");
                    let qty = get_opt_dec(leg, &["transfer_qty", "quantity"])
                        .unwrap_or(Decimal::ZERO);
                    let sto_payload = json!({
                        "sto_id": sto_id,
                        "from_plant": from_pl,
                        "to_plant": to_pl,
                        "part_id": part,
                        "quantity": qty.to_string(),
                    });
                    domain_events.push(EventEnvelope::new(
                        proposal.company.clone(),
                        proposal.plant.clone(),
                        &actor.id,
                        writer_id,
                        "sto",
                        &sto_id,
                        EVENT_STO_CREATED,
                        sto_payload.clone(),
                    ));
                    if let Some(db) = db_opt {
                        db.upsert_sto(&StoRow {
                            sto_id: sto_id.clone(),
                            company: proposal.company.clone(),
                            supplying_plant: from_pl.to_string(),
                            receiving_plant: to_pl.to_string(),
                            part_id: part.to_string(),
                            qty_ordered_str: qty.normalize().to_string(),
                            qty_in_transit_str: "0".to_string(),
                            qty_received_str: "0".to_string(),
                            due_date: None,
                            status: "open".to_string(),
                            segment: None,
                            payload_json: serde_json::to_string(&sto_payload)
                                .unwrap_or_else(|_| "{}".to_string()),
                            updated_seq: 0,
                            updated_at: Utc::now().to_rfc3339(),
                        })?;
                    }
                    stos_created.push(sto_id);
                }
                domain_events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "sap_atp_rescue",
                    &agg_id,
                    EVENT_SAP_B1_STOCKOUT_RESCUED,
                    p.clone(),
                ));
            } else if action_lower.contains("counterparty") {
                domain_events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    proposal.plant.clone(),
                    &actor.id,
                    writer_id,
                    "sap_intercompany",
                    &agg_id,
                    EVENT_SAP_COUNTERPARTY_CREATED,
                    p.clone(),
                ));
            }

            let result = json!({
                "action": "sap_repair_applied",
                "proposal_id": proposal.id,
                "record_key": agg_id,
                "master_records_mutated": master_records_mutated,
                "stos_created": stos_created,
                "details": p,
            });
            domain_events.push(EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sap_repair",
                &agg_id,
                EVENT_SAP_REPAIR_APPLIED,
                result.clone(),
            ));
            store.append(&domain_events)?;
            Ok(result)
        }

        ProposalKind::EcoProposal => {
            Authorizer::check(
                actor,
                Permission::ApproveEco,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::EcoProposal, p)? {
                ProposalPayload::EcoProposal(e) => e,
                _ => unreachable!(),
            };
            let eco_id = parsed
                .eco_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.id)
                .to_string();
            let part_id = parsed
                .part_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&eco_id)
                .to_string();
            let from_rev = parsed
                .from_revision
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("A")
                .to_string();
            let to_rev = parsed
                .to_revision
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let effective_date = parsed
                .effective_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();

            let mut persisted_eco = false;
            let mut master_boms_updated = 0usize;
            let mut master_routings_updated = 0usize;
            let mut master_items_updated = 0usize;
            let mut held_work_orders: Vec<String> = Vec::new();

            if let Some(db) = db_opt {
                let now_rfc = Utc::now().to_rfc3339();
                let to_rev_eff = to_rev.clone().unwrap_or_else(|| from_rev.clone());
                let eco_title = parsed
                    .title
                    .clone()
                    .unwrap_or_else(|| proposal.title.clone());
                let canonical_bom_changes: Vec<EcoBomChangeRecord> = parsed
                    .bom_changes
                    .iter()
                    .filter_map(|ch| {
                        let comp = ch.component_part_id.trim();
                        if comp.is_empty() {
                            return None;
                        }
                        let norm_action = match ch.action.trim().to_ascii_lowercase().as_str() {
                            "add" => "add",
                            "remove" | "delete" => "remove",
                            "replace" | "replace_part" => "replace_part",
                            _ => "change_qty",
                        };
                        Some(EcoBomChangeRecord {
                            action: norm_action.to_string(),
                            part_id: PartId::new(comp),
                            replacement_part_id: ch
                                .replacement_part_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(PartId::new),
                            qty_per: ch.new_qty,
                            unit: ch
                                .unit
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .and_then(|s| Unit::parse(s).ok()),
                            note: None,
                        })
                    })
                    .collect();

                let mut canonical_eco = EcoRecord {
                    eco_id: eco_id.clone(),
                    company: proposal.company.clone(),
                    part_id: PartId::new(&part_id),
                    from_rev: Revision::new(&from_rev),
                    to_rev: Revision::new(&to_rev_eff),
                    title: eco_title.clone(),
                    reason: Some(reason.clone()),
                    status: "implemented".to_string(),
                    process_kind: parsed.process_kind.clone(),
                    before_file_id: parsed.before_file_id.clone(),
                    after_file_id: parsed.after_file_id.clone(),
                    affected_op_seq: None,
                    held_work_orders: Vec::new(),
                    stale_nc_programs: Vec::new(),
                    bom_changes: canonical_bom_changes,
                    effective_date,
                    routing_changes: Vec::new(),
                    sales_order_id: None,
                    customer_id: None,
                    wbs_id: None,
                    source_ncr_id: None,
                    source_capa_id: None,
                    workflow_id: None,
                    lane: None,
                    priority: None,
                    assignee: None,
                    due_date: None,
                    external_issue_key: None,
                    drafted_by: Some(proposal.proposed_by.clone()),
                    rejected_reason: None,
                    changes_requested_note: None,
                    created_at: Some(now_rfc.clone()),
                };
                let mut eco_row = EcoRow {
                    eco_id: eco_id.clone(),
                    company: proposal.company.clone(),
                    part_id: part_id.clone(),
                    from_rev: from_rev.clone(),
                    to_rev: to_rev_eff.clone(),
                    title: eco_title,
                    status: "implemented".to_string(),
                    process_kind: parsed.process_kind.clone(),
                    before_file_id: parsed.before_file_id.clone(),
                    after_file_id: parsed.after_file_id.clone(),
                    payload_json: serde_json::to_string(&canonical_eco)?,
                    created_at: now_rfc.clone(),
                    updated_at: now_rfc,
                };

                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    TenantDb::upsert_eco_in_tx(tx, &eco_row)?;
                    persisted_eco = true;

                    // 1. Update matching MasterStore BomRecord(s): bump revision + apply bom_changes.
                    let boms = MasterStore::list::<BomRecord>(
                        tx,
                        &ListQuery {
                            company: Some(proposal.company.as_str().to_string()),
                            include_archived: false,
                            limit: Some(500),
                            ..Default::default()
                        },
                    )?;
                    let mut matched_any_bom = false;
                    for se in boms.items {
                        if se.data.parent_item_id.as_str() != part_id {
                            continue;
                        }
                        if let Some(ref pl) = proposal.plant
                            && &se.data.plant_id != pl
                        {
                            continue;
                        }
                        matched_any_bom = true;
                        let mut bom = se.data;
                        if let Some(ref next_rev) = to_rev {
                            bom.revision = Revision::new(next_rev);
                        }
                        if let Some(eff) = effective_date {
                            bom.valid_from = Some(eff);
                        }
                        apply_eco_bom_changes(&mut bom.lines, &parsed.bom_changes, effective_date);
                        MasterStore::update(tx, &bom, se.version)?;
                        master_boms_updated += 1;
                    }
                    // If ECO defines BOM additions for a part that has no BomRecord yet, create it cleanly.
                    if !matched_any_bom && !parsed.bom_changes.is_empty() {
                        let mut lines = Vec::new();
                        apply_eco_bom_changes(&mut lines, &parsed.bom_changes, effective_date);
                        if !lines.is_empty() {
                            let plant = proposal
                                .plant
                                .clone()
                                .unwrap_or_else(|| PlantId::new(format!("{}-01", proposal.company.as_str())));
                            let new_bom = BomRecord {
                                id: format!("BOM-{}-{}", part_id, to_rev_eff),
                                company: proposal.company.clone(),
                                plant_id: plant,
                                parent_item_id: PartId::new(&part_id),
                                revision: Revision::new(&to_rev_eff),
                                alt_bom: "01".to_string(),
                                valid_from: effective_date,
                                valid_to: None,
                                base_qty: Decimal::ONE,
                                lines,
                            };
                            MasterStore::create(tx, &new_bom)?;
                            master_boms_updated += 1;
                        }
                    }

                    // 2. Bump RoutingRecord revision(s) for `part_id` when `to_rev` is specified.
                    if let Some(ref next_rev) = to_rev {
                        let routings = MasterStore::list::<RoutingRecord>(
                            tx,
                            &ListQuery {
                                company: Some(proposal.company.as_str().to_string()),
                                include_archived: false,
                                limit: Some(500),
                                ..Default::default()
                            },
                        )?;
                        for se in routings.items {
                            if se.data.item_id.as_str() != part_id {
                                continue;
                            }
                            if let Some(ref pl) = proposal.plant
                                && &se.data.plant_id != pl
                            {
                                continue;
                            }
                            let mut rt = se.data;
                            rt.revision = Revision::new(next_rev);
                            MasterStore::update(tx, &rt, se.version)?;
                            master_routings_updated += 1;
                        }
                    }

                    // 3. Update ItemRecord CAD/revision metadata if the item exists in MasterStore.
                    if let Some(se) = MasterStore::get::<ItemRecord>(tx, &part_id)? {
                        let mut item = se.data;
                        if let Some(ref model) = parsed.cad_model {
                            item.cad_file = Some(model.clone());
                        }
                        if let Some(ref digest) = parsed.cad_digest {
                            item.cad_digest = Some(digest.clone());
                        }
                        if let Some(ref next_rev) = to_rev {
                            item.revision = Some(Revision::new(next_rev));
                            let tag = format!("[Rev {next_rev} via {eco_id}]");
                            if !item.description.contains(&tag) {
                                if item.description.trim().is_empty() {
                                    item.description = tag;
                                } else {
                                    item.description = format!("{} {tag}", item.description.trim());
                                }
                            }
                        }
                        MasterStore::update(tx, &item, se.version)?;
                        master_items_updated += 1;
                    }
                    Ok(())
                })?;

                // 4. Place MES Stop-Work Hold on open work orders for `part_id` when requested
                //    (or when `to_revision` advances an item with live open work orders).
                if (parsed.place_mes_hold || to_rev.is_some())
                    && actor.has_permission(Permission::ReleaseProduction)
                {
                    let mut ops = OpsEngine::new(writer_id);
                    if ops.replay_orders_from_store(db, Some(&proposal.company)).is_ok() {
                        let open_wo_ids: Vec<WorkOrderId> = ops
                            .work_orders()
                            .values()
                            .filter(|wo| {
                                wo.part_id.as_str() == part_id && wo.status.is_open_for_scheduling()
                            })
                            .map(|wo| wo.id.clone())
                            .collect();
                        for wo_id in open_wo_ids {
                            if ops
                                .place_eco_hold(db, actor, &wo_id, &eco_id, &reason, today, true)
                                .is_ok()
                            {
                                held_work_orders.push(wo_id.as_str().to_string());
                            }
                        }
                    }
                }
                if !held_work_orders.is_empty() {
                    canonical_eco.held_work_orders = held_work_orders.clone();
                    eco_row.payload_json = serde_json::to_string(&canonical_eco)?;
                    eco_row.updated_at = Utc::now().to_rfc3339();
                    let _ = db.upsert_eco(&eco_row);
                }
            }

            let result = json!({
                "action": "eco_proposal_released",
                "eco_id": eco_id,
                "part_id": part_id,
                "from_revision": from_rev,
                "to_revision": to_rev,
                "proposal_id": proposal.id,
                "released_by": actor.id,
                "persisted_eco": persisted_eco,
                "master_boms_updated": master_boms_updated,
                "master_routings_updated": master_routings_updated,
                "master_items_updated": master_items_updated,
                "held_work_orders": held_work_orders,
                "details": p,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "eco",
                &eco_id,
                EVENT_ECO_PROPOSAL_RELEASED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }

        ProposalKind::ReschedulePo => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::ReschedulePo, p)? {
                ProposalPayload::ReschedulePo(r) => r,
                _ => unreachable!(),
            };
            let new_date = NaiveDate::parse_from_str(parsed.new_expected_delivery.trim(), "%Y-%m-%d")
                .map_err(|_| {
                    ErpError::Validation(format!(
                        "invalid new_expected_delivery '{}'; expected YYYY-MM-DD",
                        parsed.new_expected_delivery
                    ))
                })?;
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let mut po = PurchaseOrder::replay_from_store_for_company(
                store,
                &proposal.company,
                parsed.po_id.trim(),
            )?;
            let ev = match parsed.line_no {
                Some(ln) => po.reschedule(&[(ln, new_date)], &reason, actor, store, writer_id)?,
                None => po.reschedule_all_lines(new_date, &reason, actor, store, writer_id)?,
            };
            if let Some(db) = db_opt {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(se) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
                        let mut rec = se.data;
                        rec.expected_date = Some(new_date);
                        MasterStore::update(tx, &rec, se.version)?;
                    }
                    Ok(())
                });
            }
            Ok(json!({
                "action": "reschedule_po",
                "po_id": po.id,
                "line_no": parsed.line_no,
                "new_expected_delivery": new_date.to_string(),
                "reason": reason,
                "domain_event_id": ev.id,
            }))
        }

        ProposalKind::CancelPo => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::CancelPo, p)? {
                ProposalPayload::CancelPo(c) => c,
                _ => unreachable!(),
            };
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let mut po = PurchaseOrder::replay_from_store_for_company(
                store,
                &proposal.company,
                parsed.po_id.trim(),
            )?;
            let ev = po.cancel(&reason, actor, store, writer_id)?;
            if let Some(db) = db_opt {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(se) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
                        let mut rec = se.data;
                        rec.status = PurchaseOrderStatus::Cancelled;
                        MasterStore::update(tx, &rec, se.version)?;
                    }
                    Ok(())
                });
            }
            Ok(json!({
                "action": "cancel_po",
                "po_id": po.id,
                "status": "cancelled",
                "reason": reason,
                "domain_event_id": ev.id,
            }))
        }

        ProposalKind::RescheduleWo => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::RescheduleWo, p)? {
                ProposalPayload::RescheduleWo(r) => r,
                _ => unreachable!(),
            };
            let start = NaiveDate::parse_from_str(parsed.new_planned_start.trim(), "%Y-%m-%d")
                .map_err(|_| {
                    ErpError::Validation(format!(
                        "invalid new_planned_start '{}'; expected YYYY-MM-DD",
                        parsed.new_planned_start
                    ))
                })?;
            let due = NaiveDate::parse_from_str(parsed.new_planned_due.trim(), "%Y-%m-%d")
                .map_err(|_| {
                    ErpError::Validation(format!(
                        "invalid new_planned_due '{}'; expected YYYY-MM-DD",
                        parsed.new_planned_due
                    ))
                })?;
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let wo_id = WorkOrderId::new(parsed.work_order_id.trim());
            let mut ops = OpsEngine::new(writer_id);
            ops.replay_orders_from_store(store, Some(&proposal.company))?;
            let outcome =
                ops.reschedule_work_order(store, actor, &wo_id, start, due, &reason)?;
            if let Some(db) = db_opt {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(se) = MasterStore::get::<WorkOrderRecord>(tx, wo_id.as_str())? {
                        let mut rec = se.data;
                        rec.start_date = start;
                        rec.due_date = due;
                        MasterStore::update(tx, &rec, se.version)?;
                    }
                    Ok(())
                });
            }
            Ok(json!({
                "action": "reschedule_wo",
                "work_order_id": outcome.order.id,
                "new_planned_start": start.to_string(),
                "new_planned_due": due.to_string(),
                "reason": reason,
                "domain_event_id": outcome.events.first().map(|e| e.id),
            }))
        }

        ProposalKind::CreditRelease => {
            Authorizer::check(
                actor,
                Permission::PostJournal,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::CreditRelease, p)? {
                ProposalPayload::CreditRelease(c) => c,
                _ => unreachable!(),
            };
            let so_id = parsed.sales_order_id.trim().to_string();
            if so_id.is_empty() {
                return Err(ErpError::Validation(
                    "credit_release proposal requires non-empty sales_order_id".into(),
                ));
            }
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let audit_body = if reason.trim().is_empty() {
                format!("Credit hold released via proposal {}", proposal.id)
            } else {
                format!(
                    "Credit hold released via proposal {} — {}",
                    proposal.id, reason
                )
            };
            let actor_label = if actor.display_name.trim().is_empty() {
                actor.id.clone()
            } else {
                actor.display_name.clone()
            };

            let mut updated_master = false;
            let mut audit_note_id: Option<String> = None;
            let mut customer_hold_cleared = false;
            let mut so_plant = proposal.plant.clone();

            if let Some(db) = db_opt {
                let note_seq = db.next_sequence(&format!("NOTE-{}", proposal.company.as_str()))?;
                let note_id = format!("NOTE-{note_seq:04}");
                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    let Some(stored) = MasterStore::get::<SalesOrderRecord>(tx, &so_id)? else {
                        return Err(ErpError::NotFound(format!(
                            "sales order '{so_id}' not found"
                        )));
                    };
                    if stored.data.company != proposal.company {
                        return Err(ErpError::Unauthorized {
                            actor: actor.id.clone(),
                            permission: "credit_release".to_string(),
                            company: stored.data.company.as_str().to_string(),
                        });
                    }
                    let mut rec = stored.data;
                    so_plant = Some(rec.plant_id.clone());
                    rec.credit_status = Some("released".to_string());
                    if let Some(ref target_note_id) = parsed.note_id {
                        for n in &mut rec.notes {
                            if n.id == target_note_id.trim() {
                                n.resolved = true;
                                n.status = "resolved".to_string();
                            }
                        }
                    }
                    rec.notes.push(SalesOrderNoteRecord {
                        id: note_id.clone(),
                        created_at: Utc::now().to_rfc3339(),
                        author: actor_label.clone(),
                        department: Some("Finance".to_string()),
                        kind: "note".to_string(),
                        body: audit_body.clone(),
                        resolved: true,
                        status: "resolved".to_string(),
                        assignee: None,
                        priority: None,
                        linked_blocker_code: Some("CREDIT_HOLD".to_string()),
                        workaround_summary: None,
                        proposal_id: Some(proposal.id.clone()),
                    });
                    let customer_id = rec.customer_id.clone();
                    MasterStore::update(tx, &rec, stored.version)?;
                    updated_master = true;
                    audit_note_id = Some(note_id.clone());

                    if parsed.clear_customer_credit_hold
                        && let Some(cust_stored) =
                            MasterStore::get::<CustomerRecord>(tx, customer_id.as_str())?
                        && cust_stored.data.company == proposal.company
                        && cust_stored.data.credit_hold
                    {
                        let mut cust = cust_stored.data;
                        cust.credit_hold = false;
                        MasterStore::update(tx, &cust, cust_stored.version)?;
                        customer_hold_cleared = true;
                    }
                    Ok(())
                })?;
            }

            let ev = EventEnvelope::new(
                proposal.company.clone(),
                so_plant,
                &actor.id,
                writer_id,
                "so",
                &so_id,
                "so.blocks_updated",
                json!({
                    "sales_order_id": so_id,
                    "credit_status": "released",
                    "proposal_id": proposal.id,
                    "summary": audit_body,
                    "released_by": actor.id,
                }),
            );
            store.append(&[ev.clone()])?;

            Ok(json!({
                "action": "credit_release",
                "sales_order_id": so_id,
                "credit_status": "released",
                "updated_master": updated_master,
                "customer_hold_cleared": customer_hold_cleared,
                "audit_note_id": audit_note_id,
                "proposal_id": proposal.id,
                "released_by": actor.id,
                "domain_event_id": ev.id,
            }))
        }

        ProposalKind::BlockRelease => {
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::BlockRelease, p)? {
                ProposalPayload::BlockRelease(b) => b,
                _ => unreachable!(),
            };
            let so_id = parsed.sales_order_id.trim().to_string();
            if so_id.is_empty() {
                return Err(ErpError::Validation(
                    "block_release proposal requires non-empty sales_order_id".into(),
                ));
            }
            let (clear_delivery, clear_billing) = resolve_block_release_targets(
                parsed.block_kind.as_deref(),
                parsed.clear_delivery_block,
                parsed.clear_billing_block,
            );
            if !clear_delivery && !clear_billing {
                return Err(ErpError::Validation(
                    "block_release must clear delivery_block, billing_block, or both".into(),
                ));
            }
            if !actor.can_access_scope(&proposal.company, proposal.plant.as_ref()) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "block_release".to_string(),
                    company: proposal.company.as_str().to_string(),
                });
            }
            verify_governed_sales_release_authority(
                actor,
                ProposalKind::BlockRelease,
                p,
                &proposal.company,
                None,
                "block_release",
            )?;

            let is_eng_payload = is_engineering_block_release(p, None);
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let actor_label = if actor.display_name.trim().is_empty() {
                actor.id.clone()
            } else {
                actor.display_name.clone()
            };
            let department = parsed
                .department
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if clear_billing && !clear_delivery {
                        "Finance".to_string()
                    } else if is_eng_payload {
                        "Engineering".to_string()
                    } else {
                        "Finance".to_string()
                    }
                });

            let mut updated_master = false;
            let mut audit_note_id: Option<String> = None;
            let mut prev_delivery: Option<String> = None;
            let mut prev_billing: Option<String> = None;
            let mut final_delivery: Option<String> = None;
            let mut final_billing: Option<String> = None;
            let mut so_plant = proposal.plant.clone();
            let mut audit_body = String::new();

            if let Some(db) = db_opt {
                let note_seq = db.next_sequence(&format!("NOTE-{}", proposal.company.as_str()))?;
                let note_id = format!("NOTE-{note_seq:04}");
                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    let Some(stored) = MasterStore::get::<SalesOrderRecord>(tx, &so_id)? else {
                        return Err(ErpError::NotFound(format!(
                            "sales order '{so_id}' not found"
                        )));
                    };
                    if stored.data.company != proposal.company {
                        return Err(ErpError::Unauthorized {
                            actor: actor.id.clone(),
                            permission: "block_release".to_string(),
                            company: stored.data.company.as_str().to_string(),
                        });
                    }
                    verify_governed_sales_release_authority(
                        actor,
                        ProposalKind::BlockRelease,
                        p,
                        &proposal.company,
                        stored.data.delivery_block.as_deref(),
                        "block_release",
                    )?;
                    let live_is_eng = is_engineering_block_release(
                        p,
                        stored.data.delivery_block.as_deref(),
                    );
                    let audit_department = if clear_billing {
                        "Finance".to_string()
                    } else if clear_delivery && !live_is_eng {
                        "Finance".to_string()
                    } else {
                        department.clone()
                    };
                    let mut rec = stored.data;
                    so_plant = Some(rec.plant_id.clone());
                    prev_delivery = rec.delivery_block.clone();
                    prev_billing = rec.billing_block.clone();

                    let mut parts = Vec::new();
                    if clear_delivery {
                        if let Some(ref prev) = prev_delivery {
                            parts.push(format!("Delivery block cleared (was \"{prev}\")"));
                        } else {
                            parts.push("Delivery block cleared".to_string());
                        }
                        rec.delivery_block = None;
                    }
                    if clear_billing {
                        if let Some(ref prev) = prev_billing {
                            parts.push(format!("Billing block cleared (was \"{prev}\")"));
                        } else {
                            parts.push("Billing block cleared".to_string());
                        }
                        rec.billing_block = None;
                    }
                    final_delivery = rec.delivery_block.clone();
                    final_billing = rec.billing_block.clone();

                    audit_body = if reason.trim().is_empty() {
                        format!("{} via proposal {}", parts.join("; "), proposal.id)
                    } else {
                        format!(
                            "{} via proposal {} — {}",
                            parts.join("; "),
                            proposal.id,
                            reason
                        )
                    };

                    if let Some(ref target_note_id) = parsed.note_id {
                        for n in &mut rec.notes {
                            if n.id == target_note_id.trim() {
                                n.resolved = true;
                                n.status = "resolved".to_string();
                            }
                        }
                    }
                    let blocker_code = match (clear_delivery, clear_billing) {
                        (true, true) => "DELIVERY_AND_BILLING_BLOCK",
                        (true, false) => "DELIVERY_BLOCK",
                        (false, true) => "BILLING_BLOCK",
                        (false, false) => "BLOCK",
                    };
                    rec.notes.push(SalesOrderNoteRecord {
                        id: note_id.clone(),
                        created_at: Utc::now().to_rfc3339(),
                        author: actor_label.clone(),
                        department: Some(audit_department),
                        kind: "note".to_string(),
                        body: audit_body.clone(),
                        resolved: true,
                        status: "resolved".to_string(),
                        assignee: None,
                        priority: None,
                        linked_blocker_code: Some(blocker_code.to_string()),
                        workaround_summary: None,
                        proposal_id: Some(proposal.id.clone()),
                    });
                    MasterStore::update(tx, &rec, stored.version)?;
                    updated_master = true;
                    audit_note_id = Some(note_id.clone());
                    Ok(())
                })?;
            } else {
                let mut parts = Vec::new();
                if clear_delivery {
                    parts.push("Delivery block cleared");
                }
                if clear_billing {
                    parts.push("Billing block cleared");
                }
                audit_body = if reason.trim().is_empty() {
                    format!("{} via proposal {}", parts.join("; "), proposal.id)
                } else {
                    format!(
                        "{} via proposal {} — {}",
                        parts.join("; "),
                        proposal.id,
                        reason
                    )
                };
            }

            let ev = EventEnvelope::new(
                proposal.company.clone(),
                so_plant,
                &actor.id,
                writer_id,
                "so",
                &so_id,
                "so.blocks_updated",
                json!({
                    "sales_order_id": so_id,
                    "cleared_delivery_block": clear_delivery,
                    "cleared_billing_block": clear_billing,
                    "delivery_block": final_delivery,
                    "billing_block": final_billing,
                    "proposal_id": proposal.id,
                    "summary": audit_body,
                    "released_by": actor.id,
                }),
            );
            store.append(&[ev.clone()])?;

            Ok(json!({
                "action": "block_release",
                "sales_order_id": so_id,
                "cleared_delivery_block": clear_delivery,
                "cleared_billing_block": clear_billing,
                "previous_delivery_block": prev_delivery,
                "previous_billing_block": prev_billing,
                "delivery_block": final_delivery,
                "billing_block": final_billing,
                "updated_master": updated_master,
                "audit_note_id": audit_note_id,
                "proposal_id": proposal.id,
                "released_by": actor.id,
                "domain_event_id": ev.id,
            }))
        }

        ProposalKind::PricingApproval => {
            Authorizer::check(
                actor,
                Permission::PostJournal,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let parsed = match ProposalPayload::parse_for_kind(ProposalKind::PricingApproval, p)? {
                ProposalPayload::PricingApproval(pa) => pa,
                _ => unreachable!(),
            };
            let so_id = parsed.sales_order_id.trim().to_string();
            if so_id.is_empty() {
                return Err(ErpError::Validation(
                    "pricing_approval proposal requires non-empty sales_order_id".into(),
                ));
            }
            let reason = parsed
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&proposal.summary)
                .to_string();
            let audit_body = if reason.trim().is_empty() {
                format!(
                    "Pricing margin-floor override approved via proposal {}",
                    proposal.id
                )
            } else {
                format!(
                    "Pricing margin-floor override approved via proposal {} — {}",
                    proposal.id, reason
                )
            };
            let actor_label = if actor.display_name.trim().is_empty() {
                actor.id.clone()
            } else {
                actor.display_name.clone()
            };

            let mut updated_master = false;
            let mut audit_note_id: Option<String> = None;
            let mut so_plant = proposal.plant.clone();
            let resolved_line_no = parsed.line_no;
            let resolved_item_id = parsed
                .item_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let resolved_approved_unit_price = parsed.approved_unit_price;

            if let Some(db) = db_opt {
                let note_seq = db.next_sequence(&format!("NOTE-{}", proposal.company.as_str()))?;
                let note_id = format!("NOTE-{note_seq:04}");
                db.with_writer_tx(|tx| {
                    MasterStore::init_schema(tx)?;
                    let Some(stored) = MasterStore::get::<SalesOrderRecord>(tx, &so_id)? else {
                        return Err(ErpError::NotFound(format!(
                            "sales order '{so_id}' not found"
                        )));
                    };
                    if stored.data.company != proposal.company {
                        return Err(ErpError::Unauthorized {
                            actor: actor.id.clone(),
                            permission: "pricing_approval".to_string(),
                            company: stored.data.company.as_str().to_string(),
                        });
                    }
                    let mut rec = stored.data;
                    so_plant = Some(rec.plant_id.clone());
                    if let Some(terms) = p.get("terms") {
                        let line = rec.lines.iter().find(|line| {
                            Some(line.line_no) == resolved_line_no
                                && Some(line.item_id.as_str()) == resolved_item_id.as_deref()
                                && Some(line.unit_price) == resolved_approved_unit_price
                                && rec.price_terms(line) == *terms
                        });
                        if line.is_none() || !rec.awaiting_price(&proposal.id, p) {
                            return Err(ErpError::Validation(
                                "This price request is out of date. Review the current order before approving.".into(),
                            ));
                        }
                    }
                    if let Some(ref target_note_id) = parsed.note_id {
                        for n in &mut rec.notes {
                            if n.id == target_note_id.trim() {
                                n.resolved = true;
                                n.status = "resolved".to_string();
                            }
                        }
                    }
                    rec.notes.push(SalesOrderNoteRecord {
                        id: note_id.clone(),
                        created_at: Utc::now().to_rfc3339(),
                        author: actor_label.clone(),
                        department: Some("Finance".to_string()),
                        kind: "note".to_string(),
                        body: audit_body.clone(),
                        resolved: true,
                        status: "resolved".to_string(),
                        assignee: None,
                        priority: None,
                        linked_blocker_code: Some("BELOW_MARGIN_FLOOR".to_string()),
                        workaround_summary: None,
                        proposal_id: Some(proposal.id.clone()),
                    });
                    MasterStore::update(tx, &rec, stored.version)?;
                    updated_master = true;
                    audit_note_id = Some(note_id.clone());
                    Ok(())
                })?;
            }

            let ev = EventEnvelope::new(
                proposal.company.clone(),
                so_plant,
                &actor.id,
                writer_id,
                "so",
                &so_id,
                "so.pricing_approved",
                json!({
                    "sales_order_id": so_id,
                    "line_no": resolved_line_no,
                    "item_id": resolved_item_id,
                    "approved_unit_price": resolved_approved_unit_price.map(|d| d.normalize().to_string()),
                    "terms": p.get("terms"),
                    "approved_margin_pct": parsed.approved_margin_pct.map(|d| d.normalize().to_string()),
                    "proposal_id": proposal.id,
                    "summary": audit_body,
                    "approved_by": actor.id,
                }),
            );
            store.append(&[ev.clone()])?;

            Ok(json!({
                "action": "pricing_approval",
                "sales_order_id": so_id,
                "line_no": resolved_line_no,
                "item_id": resolved_item_id,
                "approved_unit_price": resolved_approved_unit_price.map(|d| d.normalize().to_string()),
                "approved_margin_pct": parsed.approved_margin_pct.map(|d| d.normalize().to_string()),
                "updated_master": updated_master,
                "audit_note_id": audit_note_id,
                "proposal_id": proposal.id,
                "approved_by": actor.id,
                "domain_event_id": ev.id,
            }))
        }
    }
}

fn apply_eco_bom_changes(
    lines: &mut Vec<BomLineRecord>,
    changes: &[EcoBomChangePayload],
    effective_date: Option<NaiveDate>,
) {
    for ch in changes {
        let comp = ch.component_part_id.trim();
        if comp.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let qty = ch.new_qty.unwrap_or(Decimal::ONE);
                if let Some(existing) = lines
                    .iter_mut()
                    .find(|l| l.component_item_id.as_str() == comp)
                {
                    existing.qty_per = qty;
                    if effective_date.is_some() {
                        existing.effective_from = effective_date;
                    }
                } else {
                    lines.push(BomLineRecord {
                        component_item_id: PartId::new(comp),
                        qty_per: qty,
                        unit: parse_unit(ch.unit.as_deref()),
                        fixed_qty: false,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: None,
                        is_optional: false,
                        effective_from: effective_date,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    });
                }
            }
            "remove" => {
                lines.retain(|l| l.component_item_id.as_str() != comp);
            }
            "replace" => {
                if let Some(repl) = ch
                    .replacement_part_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    for l in lines.iter_mut() {
                        if l.component_item_id.as_str() == comp {
                            l.component_item_id = PartId::new(repl);
                            if let Some(q) = ch.new_qty {
                                l.qty_per = q;
                            }
                            if effective_date.is_some() {
                                l.effective_from = effective_date;
                            }
                        }
                    }
                }
            }
            "update_qty" => {
                if let Some(q) = ch.new_qty {
                    for l in lines.iter_mut() {
                        if l.component_item_id.as_str() == comp {
                            l.qty_per = q;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_configurator::{box_solid, finalize_scene};
    use bomcad_erp_core::{InMemoryEventStore, Qty, WbsId};
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
    use bomcad_platform_db::TenantDb;

    fn agent_actor(co: &str) -> Actor {
        Actor {
            id: "agent-claude".to_string(),
            display_name: "External Agent".to_string(),
            roles: vec![Role::Agent],
            allowed_companies: vec![CompanyCode::new(co)],
            allowed_plants: vec![],
        }
    }

    fn human_actor(id: &str, roles: Vec<Role>, cos: Vec<&str>) -> Actor {
        Actor {
            id: id.to_string(),
            display_name: id.to_string(),
            roles,
            allowed_companies: cos.into_iter().map(CompanyCode::new).collect(),
            allowed_plants: vec![],
        }
    }

    #[test]
    fn proposal_bus_lifecycle_batch_approve_agent_rbac_and_idempotent_execute() {
        let db = TenantDb::open_in_memory().expect("open TenantDb");
        let mut bus = ProposalBus::new();
        let agent = agent_actor("US01");
        let auditor = human_actor("auditor-1", vec![Role::Auditor], vec!["US01"]);
        let accountant = human_actor("acct-1", vec![Role::Accountant], vec!["US01"]);
        let buyer = human_actor("buyer-1", vec![Role::Buyer], vec!["US01"]);
        let admin = Actor::system_admin("derek");

        let valid_accts: BTreeSet<String> = ["1100", "2100", "6320", "4000"]
            .into_iter()
            .map(String::from)
            .collect();
        let ctx = VerificationContext {
            valid_accounts: Some(valid_accts),
            store: Some(&db),
            ..Default::default()
        };

        // 1. Agent stages a valid balanced Books journal proposal -> PendingApproval + DeepLink!
        let j_prop = bus
            .propose(
                &db,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-JE-001".into()),
                    area: WorkspaceArea::Books,
                    kind: "journal".into(),
                    company: CompanyCode::new("US01"),
                    plant: None,
                    title: "Record shop supplies purchase".into(),
                    summary: "DR 6320 $125.00 / CR 1100 $125.00".into(),
                    source: ProposalSource::ExternalAgent,
                    required_roles: vec![],
                    payload: json!({
                        "posting_date": "2026-06-15",
                        "currency": "USD",
                        "lines": [
                            { "account": "6320", "debit": "125.00", "credit": "0", "memo": "Cutting oil" },
                            { "account": "1100", "debit": "0", "credit": "125.00", "memo": "Cash paid" }
                        ]
                    }),
                    tenant_slug: Some("acme".into()),
                },
                &ctx,
            )
            .expect("agent stages verified journal proposal");
        assert_eq!(j_prop.status, ProposalStatus::PendingApproval);
        assert!(j_prop.verification.as_ref().unwrap().passed);
        let dl = j_prop.deep_link.as_ref().expect("deep link attached");
        assert!(dl.web_path.starts_with("/books/US01/proposals/PROP-JE-001"));
        assert!(dl.direct_uri.starts_with("bomcad://books/US01/proposals/PROP-JE-001"));

        // 2. Agent stages a valid Operations PO proposal -> PendingApproval!
        let po_prop = bus
            .propose(
                &db,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-PO-001".into()),
                    area: WorkspaceArea::Operations,
                    kind: "purchase_order".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Order 6061 bar stock".into(),
                    summary: "10 bars @ $42.50 from V-STEEL".into(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: vec![],
                    payload: json!({
                        "po_id": "PO-BUS-001",
                        "vendor_id": "V-STEEL",
                        "currency": "USD",
                        "lines": [
                            { "part_id": "BAR-6061-1IN", "quantity": "10", "unit_cost": "42.50", "unit": "ea" }
                        ]
                    }),
                    tenant_slug: Some("acme".into()),
                },
                &ctx,
            )
            .expect("agent stages PO proposal");
        assert_eq!(po_prop.status, ProposalStatus::PendingApproval);

        // 3. Agent & Auditor MUST get Unauthorized on approve, batch_approve, reject, execute (even on nonexistent IDs)!
        assert!(matches!(
            bus.approve(&db, "PROP-JE-001", &agent, None),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.approve(&db, "NO-SUCH-ID", &agent, None),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.approve_batch(&db, &agent, &["PROP-JE-001".into()], None),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.reject(&db, "PROP-JE-001", &agent, "nope"),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.execute(&db, "PROP-JE-001", &agent),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.approve(&db, "PROP-JE-001", &auditor, None),
            Err(ErpError::Unauthorized { .. })
        ));
        // Wrong human role: Buyer cannot approve Accountant-only journal!
        assert!(matches!(
            bus.approve(&db, "PROP-JE-001", &buyer, None),
            Err(ErpError::Unauthorized { .. })
        ));

        // 4. 1-click Batch Approval by Admin approves BOTH Books journal & Operations PO!
        let batch = bus
            .approve_batch(
                &db,
                &admin,
                &["PROP-JE-001".into(), "PROP-PO-001".into()],
                Some("Approved in morning review".into()),
            )
            .expect("batch approve");
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|p| p.status == ProposalStatus::Approved));

        // 5. Execute journal -> real `journal.posted` in TenantDb + `proj_gl_balances` updated!
        let exec_j = bus.execute(&db, "PROP-JE-001", &accountant).expect("execute journal");
        assert_eq!(exec_j.status, ProposalStatus::Executed);
        assert!(exec_j.execution_result.is_some());

        let gl_bals = db
            .query_gl_balances(&CompanyCode::new("US01"), Some("2026-06"))
            .expect("gl balances");
        assert!(gl_bals.iter().any(|b| b.account_code == "6320" && b.debit_cents == 12_500));
        assert!(gl_bals.iter().any(|b| b.account_code == "1100" && b.credit_cents == 12_500));

        // Double execution MUST fail (both on live bus and freshly replayed bus)!
        assert!(bus.execute(&db, "PROP-JE-001", &accountant).is_err());
        let mut replayed = ProposalBus::replay(&db).expect("replay");
        assert_eq!(replayed.get("PROP-JE-001").unwrap().status, ProposalStatus::Executed);
        assert!(replayed.execute(&db, "PROP-JE-001", &admin).is_err());

        // Execute PO -> real `po.drafted` in TenantDb + `proj_documents` updated!
        let exec_po = replayed.execute(&db, "PROP-PO-001", &buyer).expect("execute PO");
        assert_eq!(exec_po.status, ProposalStatus::Executed);
        let docs = db
            .query_documents(&CompanyCode::new("US01"), Some("po"), None)
            .expect("proj_documents");
        assert!(docs.iter().any(|d| d.doc_id == "PO-BUS-001"));

        // Verify TenantDb `proj_proposals` projection parity!
        let proj_rows = db
            .query_proposals(&CompanyCode::new("US01"), Some("executed"))
            .expect("proj_proposals");
        assert_eq!(proj_rows.len(), 2);
        assert!(proj_rows.iter().all(|r| r.verification_passed));
    }

    #[test]
    fn deterministic_verification_gates_block_bad_proposals_from_pending_approval() {
        let store = InMemoryEventStore::new();
        let mut bus = ProposalBus::new();
        let agent = agent_actor("US01");
        let admin = Actor::system_admin("derek");

        let valid_accts: BTreeSet<String> = ["1100", "6320"].into_iter().map(String::from).collect();
        let ctx = VerificationContext {
            valid_accounts: Some(valid_accts),
            store: Some(&store),
            ..Default::default()
        };

        // A. Unbalanced journal + nonexistent COA account -> stays Draft, cannot be approved!
        let bad_je = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-BAD-JE".into()),
                    area: WorkspaceArea::Books,
                    kind: "journal".into(),
                    company: CompanyCode::new("US01"),
                    plant: None,
                    title: "Unbalanced entry".into(),
                    summary: "Bad math".into(),
                    source: ProposalSource::ExternalAgent,
                    required_roles: vec![],
                    payload: json!({
                        "lines": [
                            { "account": "9999", "debit": "100.00", "credit": "0" },
                            { "account": "1100", "debit": "0", "credit": "90.00" }
                        ]
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("staged as draft");
        assert_eq!(bad_je.status, ProposalStatus::Draft);
        let ver = bad_je.verification.as_ref().unwrap();
        assert!(!ver.passed);
        assert!(ver.checks.iter().any(|c| c.name == "balanced_journal" && !c.passed));
        assert!(ver.checks.iter().any(|c| c.name == "coa_accounts_exist" && !c.passed));
        assert!(bus.approve(&store, "PROP-BAD-JE", &admin, None).is_err());

        // B. Negative qty PO -> stays Draft!
        let bad_po = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-BAD-PO".into()),
                    area: WorkspaceArea::Operations,
                    kind: "purchase_order".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Negative PO".into(),
                    summary: "Invalid qty".into(),
                    source: ProposalSource::ExternalAgent,
                    required_roles: vec![],
                    payload: json!({
                        "vendor_id": "V-1",
                        "part_id": "P-1",
                        "quantity": "-5",
                        "unit_cost": "10.00"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("staged as draft");
        assert_eq!(bad_po.status, ProposalStatus::Draft);
        assert!(!bad_po.verification.as_ref().unwrap().passed);

        // C. Stock transfer where source only holds ProjectQStock (0 Unrestricted) -> stays Draft!
        let q_mov = MovementRequest::goods_receipt_po(
            "US01",
            "DE-01",
            "RAW1",
            "MOTOR-X",
            Qty::each(50),
            Decimal::from(100),
            NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            "GR-Q-1",
        )
        .with_bucket(StockBucket::ProjectQStock(WbsId::new("WBS-SECRET")));
        LedgerService::post_movement(&store, &admin, &LedgerPolicy::new(Currency::USD), q_mov)
            .expect("post ProjectQStock receipt");

        let bad_sto = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-BAD-STO".into()),
                    area: WorkspaceArea::Operations,
                    kind: "stock_transfer".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Pull ProjectQStock illegally".into(),
                    summary: "Should be blocked".into(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: vec![],
                    payload: json!({
                        "from_company": "US01",
                        "from_plant": "DE-01",
                        "to_company": "US01",
                        "to_plant": "US-01",
                        "part_id": "MOTOR-X",
                        "quantity": "10"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("staged as draft");
        assert_eq!(bad_sto.status, ProposalStatus::Draft);
        assert!(
            bad_sto
                .verification
                .as_ref()
                .unwrap()
                .checks
                .iter()
                .any(|c| c.name == "source_unrestricted_stock" && !c.passed)
        );

        // D. Real 3D bomcad-fit verification gate: clashing substitute blocked, clear substitute passes!
        let clash_scene = finalize_scene(
            vec![
                box_solid("sub_motor", [0.0, 0.0, 0.0], [30.0, 30.0, 30.0], None).unwrap(),
                box_solid("housing", [10.0, 0.0, 0.0], [40.0, 30.0, 30.0], None).unwrap(),
            ],
            json!({}),
        )
        .unwrap();
        let clear_scene = finalize_scene(
            vec![
                box_solid("sub_motor", [0.0, 0.0, 0.0], [20.0, 20.0, 20.0], None).unwrap(),
                box_solid("housing", [25.0, 0.0, 0.0], [45.0, 20.0, 20.0], None).unwrap(),
            ],
            json!({}),
        )
        .unwrap();
        let specs = vec![SubstituteFitSpec::clearance(
            "fit-1",
            "Motor to housing clearance",
            "sub_motor",
            "housing",
            2.0,
        )];

        let clash_ctx = VerificationContext {
            fit_scene: Some(&clash_scene),
            fit_specs: specs.clone(),
            ..Default::default()
        };
        let bad_sub = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-SUB-CLASH".into()),
                    area: WorkspaceArea::Operations,
                    kind: "bom_substitute".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Clashing substitute".into(),
                    summary: "Interferes with housing".into(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: vec![],
                    payload: json!({
                        "parent_part_id": "ASSY-1",
                        "original_part_id": "MTR-OLD",
                        "substitute_part_id": "MTR-BIG",
                        "qty_per": "1"
                    }),
                    tenant_slug: None,
                },
                &clash_ctx,
            )
            .expect("clash staged as draft");
        assert_eq!(bad_sub.status, ProposalStatus::Draft);
        assert!(!bad_sub.verification.as_ref().unwrap().passed);

        let clear_ctx = VerificationContext {
            fit_scene: Some(&clear_scene),
            fit_specs: specs,
            ..Default::default()
        };
        let ok_sub = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: Some("PROP-SUB-FIT".into()),
                    area: WorkspaceArea::Operations,
                    kind: "bom_substitute".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Verified clear substitute".into(),
                    summary: "5mm clearance verified".into(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: vec![],
                    payload: json!({
                        "parent_part_id": "ASSY-1",
                        "original_part_id": "MTR-OLD",
                        "substitute_part_id": "MTR-SLIM",
                        "qty_per": "1"
                    }),
                    tenant_slug: None,
                },
                &clear_ctx,
            )
            .expect("clear sub passes into PendingApproval");
        assert_eq!(ok_sub.status, ProposalStatus::PendingApproval);
        assert!(ok_sub.verification.as_ref().unwrap().passed);
    }

    #[test]
    fn all_twelve_cross_domain_kinds_verify_reject_and_execute_with_tenant_db_filters() {
        let db = TenantDb::open_in_memory().expect("open TenantDb");
        db.with_writer_tx(|tx| bomcad_master::MasterStore::init_schema(tx))
            .expect("init master schema");
        let mut bus = ProposalBus::new();
        let agent = agent_actor("US01");
        let admin = Actor::system_admin("derek");

        // Seed unrestricted stock at DE-01 so stock_transfer passes real unrestricted verification!
        let u_mov = MovementRequest::goods_receipt_po(
            "US01",
            "DE-01",
            "FG01",
            "BOLT-M8",
            Qty::each(40),
            Decimal::from(2),
            NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            "GR-U-1",
        );
        LedgerService::post_movement(&db, &admin, &LedgerPolicy::new(Currency::USD), u_mov)
            .expect("post unrestricted stock");

        let ctx = VerificationContext {
            store: Some(&db),
            ..Default::default()
        };

        let cases: Vec<(WorkspaceArea, &str, Value)> = vec![
            (
                WorkspaceArea::Books,
                "bank_categorizations",
                json!({
                    "bank_account_code": "1100",
                    "categorizations": [
                        { "line_id": "STL-1", "account_code": "6320", "amount": "-45.00", "date": "2026-06-10" },
                        { "line_id": "STL-2", "account_code": "4000", "amount": "200.00", "date": "2026-06-11" }
                    ]
                }),
            ),
            (
                WorkspaceArea::Books,
                "vendor_bill",
                json!({
                    "bill_id": "BILL-900",
                    "vendor_id": "V-METAL",
                    "date": "2026-06-10",
                    "lines": [{ "account_code": "6320", "quantity": "2", "unit_cost": "75.00" }]
                }),
            ),
            (
                WorkspaceArea::Books,
                "quote",
                json!({
                    "quote_id": "QT-900",
                    "customer_id": "CUST-1",
                    "lines": [{ "description": "Machined plate", "quantity": "5", "unit_price": "120.00" }]
                }),
            ),
            (
                WorkspaceArea::Books,
                "batch_invoices",
                json!({
                    "date": "2026-06-12",
                    "invoices": [
                        { "invoice_id": "INV-B1", "customer_id": "CUST-1", "total": "300.00" },
                        { "invoice_id": "INV-B2", "customer_id": "CUST-2", "total": "450.00" }
                    ]
                }),
            ),
            (
                WorkspaceArea::Books,
                "build",
                json!({
                    "finished_item_id": "ASM-KIT-1",
                    "quantity": "3",
                    "components": [{ "part_id": "BOLT-M8", "quantity": "12" }]
                }),
            ),
            (
                WorkspaceArea::Operations,
                "stock_transfer",
                json!({
                    "from_company": "US01",
                    "from_plant": "DE-01",
                    "to_company": "US01",
                    "to_plant": "US-01",
                    "part_id": "BOLT-M8",
                    "quantity": "15"
                }),
            ),
            (
                WorkspaceArea::Operations,
                "invoice_three_way_block",
                json!({
                    "invoice_id": "INV-BAD-77",
                    "match_block_reasons": ["Unit price variance +14.2% exceeds tolerance"]
                }),
            ),
            (
                WorkspaceArea::Operations,
                "sap_repair",
                json!({
                    "anomaly_code": "MD-INVALID-UOM",
                    "record_key": "MAT-100"
                }),
            ),
            (
                WorkspaceArea::Engineering,
                "eco_proposal",
                json!({
                    "eco_id": "ECO-500",
                    "part_id": "FRAME-01",
                    "reason": "Chamfer interference relief"
                }),
            ),
        ];

        let mut ids = Vec::new();
        for (idx, (area, kind, payload)) in cases.into_iter().enumerate() {
            let id = format!("PROP-ALL-{idx:02}");
            let rec = bus
                .propose(
                    &db,
                    &agent,
                    StageProposalRequest {
                        id: Some(id.clone()),
                        area,
                        kind: kind.into(),
                        company: CompanyCode::new("US01"),
                        plant: Some(PlantId::new("US-01")),
                        title: format!("Test {kind}"),
                        summary: format!("Verify {kind}"),
                        source: ProposalSource::ExternalAgent,
                        required_roles: vec![],
                        payload,
                        tenant_slug: Some("demo".into()),
                    },
                    &ctx,
                )
                .unwrap_or_else(|e| panic!("failed staging {kind}: {e}"));
            assert_eq!(
                rec.status,
                ProposalStatus::PendingApproval,
                "{kind} failed verification: {:?}",
                rec.verification
            );
            assert!(rec.deep_link.is_some());
            ids.push(id);
        }

        // Verify TenantDb area filtering
        let eng = ProposalBus::list_from_tenant_db(
            &db,
            &admin,
            &CompanyCode::new("US01"),
            Some(WorkspaceArea::Engineering),
            Some(ProposalStatus::PendingApproval),
        )
        .expect("list eng");
        assert_eq!(eng.len(), 1);
        assert_eq!(eng[0].kind, "eco_proposal");

        // Reject the last one (`eco_proposal`) and batch-approve + execute all others!
        let rej_id = ids.pop().unwrap();
        let rej = bus
            .reject(&db, &rej_id, &admin, "Hold for prototype test")
            .expect("reject eco");
        assert_eq!(rej.status, ProposalStatus::Rejected);

        let approved = bus
            .approve_batch(&db, &admin, &ids, Some("Batch approved".into()))
            .expect("batch approve all");
        assert_eq!(approved.len(), ids.len());

        for id in &ids {
            let ex = execute_proposal(&mut bus, &db, id, &admin)
                .unwrap_or_else(|e| panic!("failed executing {id}: {e}"));
            assert_eq!(ex.status, ProposalStatus::Executed);
            assert!(ex.execution_result.is_some());
            // Idempotent guard: second execution always fails!
            assert!(execute_proposal(&mut bus, &db, id, &admin).is_err());
        }

        // Verify replay matches live state 100%
        let replayed = ProposalBus::replay(&db).expect("replay");
        let summary = replayed.summary_for_actor(&admin, Some(&CompanyCode::new("US01")));
        assert_eq!(summary.executed, ids.len());
        assert_eq!(summary.rejected, 1);
    }

    #[test]
    fn canonical_all_eight_proposal_kinds_execute_cleanly_on_tenant_db_books_workspace() {
        use bomcad_books::{
            ImportStatementRequest, RawStatementLine, ReceivePoV2Request, StatementFormat,
            StatementSignConvention, import_statement, list_builds, list_customer_invoices,
            list_estimates, list_purchase_orders, list_vendor_bills, receive_purchase_order,
        };
        use bomcad_finance::FinanceEngine;
        use bomcad_master::{
            BomLineRecord, BomRecord, BusinessProfile, ItemKind, ItemRecord, RoutingOpRecord,
            RoutingRecord,
        };
        use std::sync::Arc;
        use tempfile::TempDir;

        let tmp = TempDir::new().expect("tempdir");
        let db = Arc::new(
            TenantDb::open(tmp.path().join("workspace.sqlite")).expect("open tenant db"),
        );
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("MAIN");
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            co.clone(),
            tmp.path().join("attachments"),
            Some(BusinessProfile::HardwareD2c),
        )
        .expect("open books workspace on tenant db");

        // Verify ZERO shadow `books_vaults/` directory is created anywhere!
        assert!(
            !tmp.path().join("books_vaults").exists(),
            "single-DB TenantDb workspace must NEVER create shadow books_vaults/"
        );

        let agent = agent_actor("US01");
        let admin = human_actor("admin-1", vec![Role::Admin], vec!["US01"]);
        let sign_off = ActionSignOff::owner_confirmed("admin-1");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            for id in ["MAIN", "WEST"] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(id),
                        company: co.clone(),
                        name: id.into(),
                        address: Default::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed both transfer plants");
        let mut ctx = VerificationContext::from_tenant_db(&db, &co).expect("ctx");
        // Seed Books COA into VerificationContext so all accounts validate deterministically.
        let accts: BTreeSet<String> = load_accounts_catalog(&ws)
            .expect("coa")
            .keys()
            .map(|a| a.as_str().to_string())
            .collect();
        ctx.valid_accounts = Some(accts);
        ctx.valid_companies = Some(BTreeSet::from([co.as_str().to_string()]));

        // Seed MasterStore Item + BOM + Routing for ECO & Build verification.
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("DRIFT-V1"),
                    company: co.clone(),
                    sku: "DRIFT-V1".into(),
                    name: "DriftSense Sensor".into(),
                    description: "DriftSense Rev A".into(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::new(4500, 2),
                    default_sell_price: Decimal::new(14900, 2),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: Some("fifo".into()),
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-DRIFT-V1".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    parent_item_id: PartId::new("DRIFT-V1"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("PCBA-V1"),
                        qty_per: Decimal::ONE,
                        unit: Unit::Ea,
                        fixed_qty: false,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: None,
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    }],
                },
            )?;
            MasterStore::create(
                tx,
                &RoutingRecord {
                    id: "RTG-DRIFT-V1".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    item_id: PartId::new("DRIFT-V1"),
                    revision: Revision::new("A"),
                    ops: vec![RoutingOpRecord {
                        op_seq: 10,
                        name: "Final Assembly".into(),
                        work_center_id: "WC-ASSY".into(),
                        setup_minutes: Decimal::new(15, 0),
                        run_minutes_per_unit: Decimal::new(5, 0),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: None,
                    }],
                },
            )?;
            Ok(())
        })
        .expect("seed master");

        // 0. `execute_books_op_on_workspace` works directly on TenantDb without shadow vault!
        let coa_res = execute_books_op_on_workspace(&ws, "books.accounts.list", json!({}))
            .expect("books.accounts.list on TenantDb");
        assert!(coa_res.is_object() || coa_res.is_array());
        assert!(!tmp.path().join("books_vaults").exists());

        let mut bus = ProposalBus::replay(db.as_ref()).expect("replay");

        // Helper: stage -> approve -> execute_on_tenant
        let mut run_proposal =
            |id: &str, area: WorkspaceArea, kind: &str, payload: Value| -> ProposalRecord {
                let staged = bus
                    .propose(
                        db.as_ref(),
                        &agent,
                        StageProposalRequest {
                            id: Some(id.into()),
                            area,
                            kind: kind.into(),
                            company: co.clone(),
                            plant: Some(plant.clone()),
                            title: format!("Canonical {id}"),
                            summary: format!("Verify {kind}"),
                            source: ProposalSource::ExternalAgent,
                            required_roles: vec![],
                            payload,
                            tenant_slug: Some("driftsense".into()),
                        },
                        &ctx,
                    )
                    .unwrap_or_else(|e| panic!("stage {id} ({kind}) failed: {e}"));
                assert_eq!(
                    staged.status,
                    ProposalStatus::PendingApproval,
                    "{id} verification failed: {:?}",
                    staged.verification
                );
                bus.approve(db.as_ref(), id, &admin, Some("Approved".into()))
                    .unwrap_or_else(|e| panic!("approve {id} failed: {e}"));
                bus.execute_on_tenant(
                    db.as_ref(),
                    Some(&ws),
                    id,
                    &admin,
                    sign_off.clone(),
                )
                .unwrap_or_else(|e| panic!("execute {id} ({kind}) failed: {e}"))
            };

        // 1. PurchaseOrder: preserves 6-dp `unit_cost_6dp`, `expected_delivery`, `landed_cost_estimate`,
        //    writes BOTH Books PO AND real MasterStore PurchaseOrderRecord (Status::Issued)!
        let po_exec = run_proposal(
            "PROP-CANON-PO",
            WorkspaceArea::Operations,
            "purchase_order",
            json!({
                "po_id": "PO-JLC-100",
                "vendor_id": "V-JLCPCB",
                "vendor_name": "JLCPCB",
                "date": "2026-06-01",
                "expected_delivery": "2026-06-15",
                "currency": "USD",
                "wbs": "WBS-PROD-1",
                "landed_cost_estimate": {
                    "freight": "120.00",
                    "tariff_duty": "85.50",
                    "allocation_method": "by_value"
                },
                "lines": [{
                    "part_id": "PCBA-V1",
                    "description": "DriftSense PCBA Rev A",
                    "quantity": "100",
                    "unit_cost_6dp": "14.800000",
                    "unit": "EA"
                }]
            }),
        );
        let po_res = po_exec.execution_result.as_ref().unwrap();
        assert_eq!(po_res["master_store_persisted"], true);
        assert_eq!(po_res["status"], "issued");
        assert_eq!(po_res["estimated_total"]["amount"], "1480.00");
        let books_pos = list_purchase_orders(&ws).expect("list books pos");
        assert!(books_pos.iter().any(|p| p.po_id == "PO-JLC-100"));
        let master_po = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-JLC-100"))
            .expect("read master po")
            .expect("master po exists");
        assert_eq!(master_po.data.status, PurchaseOrderStatus::Issued);
        assert_eq!(master_po.data.lines[0].unit_cost, Decimal::new(14800000, 6));
        assert_eq!(master_po.data.landed_cost_charges.len(), 2);

        // Receive 100 PCBAs into MAIN/WH-MAIN so the serialized Build below consumes REAL FIFO stock!
        receive_purchase_order(
            &ws,
            ReceivePoV2Request {
                receipt_id: "GR-JLC-100".into(),
                po_id: "PO-JLC-100".into(),
                date: NaiveDate::from_ymd_opt(2026, 6, 10).unwrap(),
                lot_id: "LOT-JLC-A".into(),
                quantity: Some(Decimal::new(100, 0)),
                unit_cost: None,
                unit: None,
                lines: vec![],
                landed_cost_charges: vec![],
                sign_off: sign_off.clone(),
            },
        )
        .expect("receive PO");

        // 2. Build (`"operations.bom_build"` alias!): MUST parse as `ProposalKind::Build`,
        //    accept `WorkspaceArea::Operations`, call REAL `record_build` (FIFO consumption +
        //    WIP/FG GL + conversion cost absorption + serial numbers)!
        assert_eq!(
            ProposalKind::parse("operations.bom_build"),
            Some(ProposalKind::Build)
        );
        let bld_exec = run_proposal(
            "PROP-CANON-BLD",
            WorkspaceArea::Operations,
            "operations.bom_build",
            json!({
                "work_order_id": "WO-DRIFT-01",
                "date": "2026-06-12",
                "finished_part": "DRIFT-V1",
                "revision": "A",
                "units": "5",
                "serial_numbers": ["DS-001", "DS-002", "DS-003", "DS-004", "DS-005"],
                "component_consumption": [{
                    "part_id": "PCBA-V1",
                    "lot_id": "LOT-JLC-A",
                    "total_qty": "5"
                }],
                "conversion_costs": {
                    "labor_cost": "75.00",
                    "overhead_cost": "25.00"
                }
            }),
        );
        let bld_res = bld_exec.execution_result.as_ref().unwrap();
        assert_eq!(bld_res["action"], "build_recorded");
        assert_eq!(bld_res["quantity"], "5");
        assert_eq!(bld_res["total_material_cost"], "74.00");
        assert_eq!(bld_res["total_build_cost"], "174.00");
        assert_eq!(bld_res["serials"].as_array().unwrap().len(), 5);
        let builds = list_builds(&ws).expect("list builds");
        assert!(builds.iter().any(|b| b.work_order_id == "WO-DRIFT-01"));
        // Verify FIFO raw stock deducted from 100 -> 95 and FG increased to 5!
        let ledger = StockLedger::project(ws.store(), &co).expect("ledger");
        let raw_on_hand: Decimal = ledger
            .non_zero_positions()
            .filter(|p| p.key.part_id.as_str() == "PCBA-V1")
            .map(|p| p.on_hand)
            .sum();
        let fg_on_hand: Decimal = ledger
            .non_zero_positions()
            .filter(|p| p.key.part_id.as_str() == "DRIFT-V1")
            .map(|p| p.on_hand)
            .sum();
        assert_eq!(raw_on_hand, Decimal::new(95, 0));
        assert_eq!(fg_on_hand, Decimal::new(5, 0));

        // 3. VendorBill: `quantity: 100, amount: "1480.00"` MUST NOT multiply 100 * 1480 = $148,000!
        let bill_exec = run_proposal(
            "PROP-CANON-BILL",
            WorkspaceArea::Books,
            "vendor_bill",
            json!({
                "bill_id": "INV-JLC-8821",
                "vendor_id": "V-JLCPCB",
                "vendor_name": "JLCPCB",
                "date": "2026-06-12",
                "due_date": "2026-07-12",
                "lines": [{
                    "description": "100x DriftSense PCBAs",
                    "account_code": "6320",
                    "quantity": "100",
                    "amount": "1480.00"
                }]
            }),
        );
        let bill_res = bill_exec.execution_result.as_ref().unwrap();
        assert_eq!(
            bill_res["total"], "1480.00",
            "VendorBill MUST NOT multiply qty * extended amount (100x bug!)"
        );
        let as_of = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
        let bills = list_vendor_bills(&ws, as_of).expect("list vendor bills");
        let posted_bill = bills
            .bills
            .iter()
            .find(|b| b.bill_id == "INV-JLC-8821")
            .expect("bill visible in books.bills.list");
        assert_eq!(posted_bill.amount, Decimal::new(148000, 2));

        // 4. BankCategorizations on Credit Card `2050` (BOTH single `offset_account` AND `splits[]`):
        //    MUST post `Dr Expense / Cr 2050` (NEVER `Dr 2050 / Cr Expense`, NEVER default to `1100`!).
        let imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "2050".into(),
                format: StatementFormat::JsonLines,
                source_label: "chase-ink-jun.jsonl".into(),
                sign_convention: Some(StatementSignConvention::CreditCard),
                statement_id: Some("STMT-CC-2026-06".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: None,
                lines: vec![
                    RawStatementLine {
                        date: NaiveDate::from_ymd_opt(2026, 6, 13).unwrap(),
                        external_id: Some("CC-QT-01".into()),
                        description: "QuikTrip #0214 Fuel".into(),
                        amount: Decimal::new(9418, 2), // +94.18 CC charge
                        pending: false,
                        replaces_pending_id: None,
                        removed: false,
                        check_number: None,
                    },
                    RawStatementLine {
                        date: NaiveDate::from_ymd_opt(2026, 6, 14).unwrap(),
                        external_id: Some("CC-SITEONE-02".into()),
                        description: "SiteOne Fertilizer + Supplies".into(),
                        amount: Decimal::new(48620, 2), // +486.20 CC split charge
                        pending: false,
                        replaces_pending_id: None,
                        removed: false,
                        check_number: None,
                    },
                ],
                sign_off: sign_off.clone(),
            },
        )
        .expect("import 2050 CC statement");
        assert_eq!(imp.imported_count, 2);
        let cc_lines = list_statement_lines(&ws, "2050").expect("list 2050 lines");
        let qt_id = cc_lines
            .iter()
            .find(|l| l.external_id.as_deref() == Some("CC-QT-01"))
            .unwrap()
            .line_id
            .clone();
        let so_id = cc_lines
            .iter()
            .find(|l| l.external_id.as_deref() == Some("CC-SITEONE-02"))
            .unwrap()
            .line_id
            .clone();

        let cc_exec = run_proposal(
            "PROP-CANON-CC",
            WorkspaceArea::Books,
            "books.bank_categorizations",
            json!({
                "account_code": "2050",
                "items": [
                    {
                        "line_id": qt_id,
                        "offset_account": "6320",
                        "expected_amount": "94.18",
                        "memo": "QuikTrip fuel"
                    },
                    {
                        "line_id": so_id,
                        "expected_amount": "486.20",
                        "splits": [
                            { "account": "6320", "amount": "300.00", "memo": "Supplies" },
                            { "account": "6340", "amount": "186.20", "memo": "Materials" }
                        ],
                        "memo": "SiteOne split"
                    }
                ]
            }),
        );
        let cc_res = cc_exec.execution_result.as_ref().unwrap();
        assert_eq!(cc_res["account_code"], "2050");
        assert_eq!(cc_res["is_liability_account"], true);
        assert_eq!(cc_res["categorized_count"], 2);
        let fe = FinanceEngine::new("test");
        let tb = fe
            .trial_balance(ws.store(), &co, as_of)
            .expect("trial balance");
        // Credit card liability 2050 MUST have CREDIT balance = 94.18 + 486.20 = 580.38
        // (debit - credit = -580.38), NEVER a debit balance!
        assert_eq!(
            tb.account_debit_minus_credit("2050"),
            Decimal::new(-58038, 2),
            "CC 2050 expenses MUST credit 2050 (Dr Expense / Cr 2050)!"
        );
        // Checking 1100 MUST remain untouched ($0.00) by CC categorizations!
        assert_eq!(tb.account_debit_minus_credit("1100"), Decimal::ZERO);

        // Also test Path B (direct EventStore without imported statement line) for CC 2050 sign!
        let cc_direct = run_proposal(
            "PROP-CANON-CC-DIRECT",
            WorkspaceArea::Books,
            "bank_categorizations",
            json!({
                "account_code": "2050",
                "items": [{
                    "line_id": "CC-UNIMPORTED-99",
                    "date": "2026-06-15",
                    "offset_account": "6320",
                    "expected_amount": "50.00",
                    "memo": "Unimported CC charge"
                }]
            }),
        );
        assert_eq!(cc_direct.status, ProposalStatus::Executed);
        let tb2 = fe.trial_balance(ws.store(), &co, as_of).expect("tb2");
        assert_eq!(
            tb2.account_debit_minus_credit("2050"),
            Decimal::new(-63038, 2),
            "Direct EventStore CC 2050 charge must also Dr Expense / Cr 2050!"
        );

        // 5. BatchInvoices: reads `billing_date`, `line_total`, applies KS tax zone, creates visible
        //    BooksInvoice, AND marks underlying visit billed!
        let bi_exec = run_proposal(
            "PROP-CANON-BATCH-INV",
            WorkspaceArea::Books,
            "batch_invoices",
            json!({
                "batch_id": "FRI-2026-06-19",
                "billing_date": "2026-06-19",
                "invoices": [{
                    "invoice_id": "INV-GL-001",
                    "customer_id": "CUST-HENDERSON",
                    "customer_name": "Henderson Residence",
                    "tax_zone": "KS-OVERLAND-PARK",
                    "revenue_account": "4000",
                    "line_total": "120.00",
                    "description": "Weekly Mowing + Edging",
                    "visit_ids": ["VST-101"]
                }]
            }),
        );
        let bi_res = bi_exec.execution_result.as_ref().unwrap();
        assert_eq!(bi_res["invoice_count"], 1);
        assert_eq!(bi_res["billed_visit_count"], 1);
        let invs = list_customer_invoices(&ws, as_of).expect("list invoices");
        let posted_inv = invs
            .invoices
            .iter()
            .find(|i| i.invoice_id == "INV-GL-001")
            .expect("invoice visible in books.invoices.list");
        assert_eq!(posted_inv.subtotal, Decimal::new(12000, 2));
        assert!(
            posted_inv.tax_amount > Decimal::ZERO,
            "KS-OVERLAND-PARK invoice must include real sales tax"
        );
        assert_eq!(
            posted_inv.grand_total,
            posted_inv.subtotal + posted_inv.tax_amount
        );

        // 6. Quote: mutually exclusive `50 / 250 / 1000` qty-break tiers MUST NEVER be summed!
        let qt_exec = run_proposal(
            "PROP-CANON-QUOTE",
            WorkspaceArea::Books,
            "quote",
            json!({
                "quote_id": "QT-CNC-500",
                "customer_id": "CUST-AERO",
                "customer_name": "Aero Systems",
                "date": "2026-06-18",
                "mode": "qty_breaks",
                "setup_fee": "350.00",
                "tiers": [
                    { "option_label": "Qty 50", "quantity": "50", "unit_price": "42.00" },
                    { "option_label": "Qty 250", "quantity": "250", "unit_price": "28.00" },
                    { "option_label": "Qty 1000", "quantity": "1000", "unit_price": "19.50" }
                ]
            }),
        );
        let qt_res = qt_exec.execution_result.as_ref().unwrap();
        assert_eq!(qt_res["mode"], "qty_breaks");
        assert_eq!(qt_res["setup_fee"], "350.00");
        assert!(
            qt_res["total"].is_null(),
            "Qty-break quotes must NEVER produce a summed total across mutually exclusive tiers!"
        );
        let opt_totals = qt_res["option_totals"].as_array().unwrap();
        assert_eq!(opt_totals.len(), 3);
        assert_eq!(opt_totals[0]["extended_total"], "2100.00");
        assert_eq!(opt_totals[0]["tier_total"], "2450.00");
        assert_eq!(opt_totals[1]["extended_total"], "7000.00");
        assert_eq!(opt_totals[2]["extended_total"], "19500.00");
        let ests = list_estimates(&ws).expect("list estimates");
        let est = ests
            .iter()
            .find(|e| e.estimate_id == "QT-CNC-500")
            .expect("estimate persisted in books");
        assert_eq!(est.mode, EstimateMode::QtyBreaks);
        assert_eq!(est.option_totals.len(), 3);

        // 7. Journal: preserves `DimensionTags` (including custom keys), `cost_center`, `wbs`, and `period_13`!
        let je_exec = run_proposal(
            "PROP-CANON-JE-P13",
            WorkspaceArea::Books,
            "journal",
            json!({
                "entry_id": "JE-CPA-P13-01",
                "posting_date": "2026-12-31",
                "period_13_adjustment": true,
                "cost_center": "CC-MFG",
                "wbs": "WBS-Q4",
                "dimensions": { "class": "R&D", "job_id": "DRIFT-V1", "cpa_adj": "macrs" },
                "lines": [
                    { "account": "6320", "debit": "500.00", "credit": "0" },
                    { "account": "1100", "debit": "0", "credit": "500.00" }
                ]
            }),
        );
        let je_res = je_exec.execution_result.as_ref().unwrap();
        assert_eq!(je_res["period"], "2026-13");
        assert_eq!(je_res["period_13"], true);
        let je_events = db
            .query(&EventFilter {
                company: Some(co.clone()),
                event_type: Some("journal.posted".into()),
                aggregate_id: Some("JE-CPA-P13-01".into()),
                ..Default::default()
            })
            .expect("query journal event");
        assert_eq!(je_events.len(), 1);
        let posted_je: JournalEntry =
            serde_json::from_value(je_events[0].payload.clone()).expect("parse JE");
        assert_eq!(posted_je.period.key(), "2026-13");
        assert_eq!(
            posted_je.lines[0].cost_center.as_ref().map(|c| c.as_str()),
            Some("CC-MFG")
        );
        assert_eq!(
            posted_je.lines[0].wbs.as_ref().map(|w| w.as_str()),
            Some("WBS-Q4")
        );
        let dims = posted_je.lines[0]
            .dimensions
            .as_ref()
            .expect("dimensions preserved");
        assert_eq!(dims.class.as_deref(), Some("R&D"));
        assert_eq!(dims.job_id.as_deref(), Some("DRIFT-V1"));
        assert_eq!(dims.custom.get("cpa_adj").map(String::as_str), Some("macrs"));

        // 8. EcoProposal: persists real `EcoRow` in `proj_ecos` AND updates MasterStore BOM rev & lines!
        let eco_exec = run_proposal(
            "PROP-CANON-ECO",
            WorkspaceArea::Engineering,
            "eco_proposal",
            json!({
                "eco_id": "ECO-DRIFT-B",
                "part_id": "DRIFT-V1",
                "from_revision": "A",
                "to_revision": "B",
                "reason": "Upgrade PCBA to Rev B + add thermal pad",
                "bom_changes": [
                    {
                        "action": "replace",
                        "component_part_id": "PCBA-V1",
                        "replacement_part_id": "PCBA-V2",
                        "new_qty": "1"
                    },
                    {
                        "action": "add",
                        "component_part_id": "THERM-PAD-1",
                        "new_qty": "2",
                        "unit": "EA"
                    }
                ]
            }),
        );
        let eco_res = eco_exec.execution_result.as_ref().unwrap();
        assert_eq!(eco_res["action"], "eco_proposal_released");
        assert_eq!(eco_res["persisted_eco"], true);
        assert_eq!(eco_res["master_boms_updated"], 1);
        assert_eq!(eco_res["master_routings_updated"], 1);
        assert_eq!(eco_res["master_items_updated"], 1);
        let eco_row = db
            .get_eco("ECO-DRIFT-B")
            .expect("get_eco")
            .expect("EcoRow persisted in proj_ecos");
        assert_eq!(eco_row.status, "implemented");
        assert_eq!(eco_row.to_rev, "B");
        let updated_bom = db
            .with_reader(|conn| MasterStore::get::<BomRecord>(conn, "BOM-DRIFT-V1"))
            .expect("read bom")
            .expect("bom exists");
        assert_eq!(updated_bom.data.revision.as_str(), "B");
        assert!(
            updated_bom
                .data
                .lines
                .iter()
                .any(|l| l.component_item_id.as_str() == "PCBA-V2")
        );
        assert!(
            updated_bom
                .data
                .lines
                .iter()
                .any(|l| l.component_item_id.as_str() == "THERM-PAD-1" && l.qty_per == Decimal::TWO)
        );

        // 9. StockTransfer: persists real `StoRow` into `proj_stos`!
        let sto_exec = run_proposal(
            "PROP-CANON-STO",
            WorkspaceArea::Operations,
            "stock_transfer",
            json!({
                "sto_id": "STO-MAIN-01",
                "from_company": "US01",
                "from_plant": "MAIN",
                "to_company": "US01",
                "to_plant": "WEST",
                "part_id": "PCBA-V1",
                "qty": "10",
                "unit": "EA"
            }),
        );
        assert_eq!(sto_exec.status, ProposalStatus::Executed);
        let sto_row = db
            .get_sto("STO-MAIN-01")
            .expect("get_sto")
            .expect("StoRow persisted in proj_stos");
        assert_eq!(sto_row.part_id, "PCBA-V1");
        assert_eq!(sto_row.qty_ordered_str, "10");

        // 10. SapRepair: applies real MasterStore UoM mutation!
        let rep_exec = run_proposal(
            "PROP-CANON-SAP-REP",
            WorkspaceArea::Operations,
            "sap_repair",
            json!({
                "repair_id": "REP-UOM-1",
                "repair_kind": "standardize_uom",
                "target_system": "S4Hana",
                "part_id": "DRIFT-V1",
                "to_uom": "KG",
                "reason": "Harmonize UoM"
            }),
        );
        let rep_res = rep_exec.execution_result.as_ref().unwrap();
        assert_eq!(rep_res["master_records_mutated"], 1);
        let updated_item = db
            .with_reader(|conn| MasterStore::get::<ItemRecord>(conn, "DRIFT-V1"))
            .expect("read item")
            .expect("item exists");
        assert_eq!(updated_item.data.base_unit, Unit::Kg);

        // Final check: ZERO shadow `books_vaults/` directory ever created!
        assert!(!tmp.path().join("books_vaults").exists());
    }

    #[test]
    fn approval_queue_supports_mrp_omdu_reschedule_po_cancel_po_and_reschedule_wo() {
        use crate::queue::{
            ApprovalQueue, CopilotKind, ProposalAction, ProposalRequest, ProposalSeverity,
        };
        use bomcad_erp_core::BusinessCalendar;
        use bomcad_ops::{
            CreateWorkOrderInput, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId,
            WorkCenterKind,
        };
        use bomcad_procure::{PoLine, PurchaseOrder};

        let store = InMemoryEventStore::new();
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let agent = agent_actor("US01");
        let admin = human_actor("admin-1", vec![Role::Admin], vec!["US01"]);

        // Seed real PO and WO in EventStore
        let po = PurchaseOrder::draft(
            "PO-OMDU-1",
            co.clone(),
            plant.clone(),
            VendorId::new("V-ACME"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("BOLT-M8"),
                description: "M8 Bolt".into(),
                ordered_qty: Decimal::new(100, 0),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::new(50, 2),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(NaiveDate::from_ymd_opt(2026, 7, 20).unwrap()),
            }],
            &admin,
            &store,
            "test-seed",
        )
        .expect("draft po");
        assert_eq!(po.id, "PO-OMDU-1");

        let mut ops = OpsEngine::new("test-seed");
        ops.register_work_center(WorkCenter::new(
            WorkCenterId::new("WC-1"),
            plant.clone(),
            "Assembly Bench",
            WorkCenterKind::Assembly,
            480,
            Decimal::new(50, 0),
            Decimal::new(25, 0),
            BusinessCalendar::standard_mon_fri("US"),
        ))
        .expect("register wc");
        ops.register_routing(Routing {
            id: RoutingId::new("RTG-ASSY-1"),
            part_id: PartId::new("ASSY-1"),
            revision: Revision::new("A"),
            plant: plant.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-1"),
                description: "Assemble".into(),
                setup_minutes: Decimal::new(10, 0),
                run_minutes_per_unit: Decimal::new(5, 0),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .expect("register routing");
        ops.create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-OMDU-1"),
                company: co.clone(),
                plant: plant.clone(),
                part_id: PartId::new("ASSY-1"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-ASSY-1"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::new(5000, 2)),
                planned_start: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
                planned_due: NaiveDate::from_ymd_opt(2026, 7, 25).unwrap(),
                git_commit: None,
                reservations: vec![],
            },
        )
        .expect("create wo");

        let mut queue = ApprovalQueue::new();

        // 1. ReschedulePo
        let p_resched_po = queue
            .propose(
                &store,
                &agent,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    severity: ProposalSeverity::High,
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Expedite PO-OMDU-1".into(),
                    summary: "OMDU Exception 10".into(),
                    evidence: serde_json::json!({ "exception": "10" }),
                    required_human_roles: vec![Role::Buyer, Role::Admin],
                    action_payload: ProposalAction::ReschedulePo {
                        po_id: "PO-OMDU-1".into(),
                        line_no: Some(1),
                        new_expected_delivery: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
                        previous_expected_delivery: Some(
                            NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
                        ),
                        reason: "Pull in for shortage".into(),
                    },
                },
            )
            .expect("propose reschedule po");
        queue
            .approve(&store, &p_resched_po.id, &admin, Some("OK".into()))
            .expect("approve reschedule po");
        let ex1 = queue
            .execute(&store, &p_resched_po.id, &admin)
            .expect("execute reschedule po");
        assert_eq!(ex1.status, crate::queue::ProposalStatus::Executed);

        // 2. RescheduleWo
        let p_resched_wo = queue
            .propose(
                &store,
                &agent,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    severity: ProposalSeverity::Warning,
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Reschedule WO-OMDU-1".into(),
                    summary: "OMDU Exception 15".into(),
                    evidence: serde_json::json!({ "exception": "15" }),
                    required_human_roles: vec![Role::Planner, Role::Admin],
                    action_payload: ProposalAction::RescheduleWo {
                        work_order_id: WorkOrderId::new("WO-OMDU-1"),
                        new_planned_start: NaiveDate::from_ymd_opt(2026, 7, 25).unwrap(),
                        new_planned_due: NaiveDate::from_ymd_opt(2026, 8, 5).unwrap(),
                        previous_planned_due: Some(NaiveDate::from_ymd_opt(2026, 7, 25).unwrap()),
                        reason: "Align with revised delivery".into(),
                    },
                },
            )
            .expect("propose reschedule wo");
        queue
            .approve(&store, &p_resched_wo.id, &admin, Some("OK".into()))
            .expect("approve reschedule wo");
        let ex2 = queue
            .execute(&store, &p_resched_wo.id, &admin)
            .expect("execute reschedule wo");
        assert_eq!(ex2.status, crate::queue::ProposalStatus::Executed);

        // 3. CancelPo
        let p_cancel_po = queue
            .propose(
                &store,
                &agent,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    severity: ProposalSeverity::Warning,
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Cancel PO-OMDU-1".into(),
                    summary: "OMDU Exception 20".into(),
                    evidence: serde_json::json!({ "exception": "20" }),
                    required_human_roles: vec![Role::Buyer, Role::Admin],
                    action_payload: ProposalAction::CancelPo {
                        po_id: "PO-OMDU-1".into(),
                        reason: "Surplus supply".into(),
                    },
                },
            )
            .expect("propose cancel po");
        queue
            .approve(&store, &p_cancel_po.id, &admin, Some("OK".into()))
            .expect("approve cancel po");
        let ex3 = queue
            .execute(&store, &p_cancel_po.id, &admin)
            .expect("execute cancel po");
        assert_eq!(ex3.status, crate::queue::ProposalStatus::Executed);
    }

    #[test]
    fn sequential_human_grade_ids_and_coded_domain_checks() {
        let store = InMemoryEventStore::new();
        let mut bus = ProposalBus::new();
        let agent = agent_actor("US01");
        let valid_accts: BTreeSet<String> = ["1100", "6320"].into_iter().map(String::from).collect();
        let ctx = VerificationContext {
            valid_accounts: Some(valid_accts),
            store: Some(&store),
            ..Default::default()
        };

        // 1. Omitted ID produces sequential PROP-0001 with domain checks carrying explicit codes
        //    and ZERO plumbing checks ("title_non_empty", "company_plant_scope", "area_kind_alignment").
        let p1 = bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Books,
                    kind: "journal".into(),
                    company: CompanyCode::new("US01"),
                    plant: None,
                    title: "Record cutting oil purchase".into(),
                    summary: "DR 6320 / CR 1100".into(),
                    source: ProposalSource::ExternalAgent,
                    required_roles: vec![],
                    payload: json!({
                        "posting_date": "2026-06-15",
                        "lines": [
                            { "account": "6320", "debit": "75.00", "credit": "0" },
                            { "account": "1100", "debit": "0", "credit": "75.00" }
                        ]
                    }),
                    tenant_slug: Some("acme".into()),
                },
                &ctx,
            )
            .expect("stage p1");
        assert_eq!(p1.id, "PROP-0001");
        assert_eq!(p1.status, ProposalStatus::PendingApproval);
        let ver1 = p1.verification.as_ref().unwrap();
        assert!(ver1.passed);
        assert!(!ver1.checks.is_empty());
        for chk in &ver1.checks {
            assert!(
                chk.code.as_deref().is_some_and(|c| !c.is_empty()),
                "every check must carry a semantic code: {chk:?}"
            );
            assert!(
                !matches!(
                    chk.name.as_str(),
                    "title_non_empty" | "company_plant_scope" | "area_kind_alignment"
                ),
                "passing plumbing check should not clutter user-facing checks: {chk:?}"
            );
        }
        assert_eq!(ver1.evidence["proposed_by_label"], "External Agent");
        assert_eq!(ver1.evidence["source_label"], "External tool");

        // 2. Second proposal on a fresh bus (even without replay) advances cleanly to PROP-0002.
        let mut fresh_bus = ProposalBus::new();
        let p2 = fresh_bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Operations,
                    kind: "purchase_order".into(),
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    title: "Order 6061 bar stock".into(),
                    summary: "10 bars @ $42.50".into(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: vec![],
                    payload: json!({
                        "vendor_id": "V-STEEL",
                        "lines": [
                            { "part_id": "BAR-6061", "quantity": "10", "unit_cost": "42.50" }
                        ]
                    }),
                    tenant_slug: Some("acme".into()),
                },
                &ctx,
            )
            .expect("stage p2");
        assert_eq!(p2.id, "PROP-0002");
        let ver2 = p2.verification.as_ref().unwrap();
        assert!(ver2.passed);
        assert!(ver2.checks.iter().all(|c| c.code.is_some()));
        assert_eq!(ver2.evidence["source_label"], "Automated check");

        // 3. Failing title / area alignment STILL emits coded failure checks and blocks approval.
        let bad = fresh_bus
            .propose(
                &store,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Engineering,
                    kind: "journal".into(),
                    company: CompanyCode::new("US01"),
                    plant: None,
                    title: "   ".into(),
                    summary: "Missing title + wrong area".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({ "lines": [] }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("stage bad draft");
        assert_eq!(bad.id, "PROP-0003");
        assert_eq!(bad.status, ProposalStatus::Draft);
        let bad_ver = bad.verification.as_ref().unwrap();
        assert!(!bad_ver.passed);
        assert!(
            bad_ver
                .checks
                .iter()
                .any(|c| c.name == "title_non_empty" && !c.passed && c.code.as_deref() == Some("PROP-TITLE-001"))
        );
        assert!(
            bad_ver
                .checks
                .iter()
                .any(|c| c.name == "area_kind_alignment" && !c.passed && c.code.as_deref() == Some("PROP-AREA-001"))
        );
    }

    #[test]
    fn eco_proposal_persists_canonical_eco_record_and_credit_block_releases_mutate_so() {
        use bomcad_erp_core::CustomerId;

        let db = TenantDb::open_in_memory().expect("open TenantDb");
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let agent = agent_actor("US01");
        let acct = human_actor("acct-1", vec![Role::Accountant], vec!["US01"]);
        let eng = human_actor("eng-1", vec![Role::Engineer], vec!["US01"]);
        let ctx = VerificationContext {
            store: Some(&db),
            ..Default::default()
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-REL-100".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    customer_id: CustomerId::new("CUST-1"),
                    customer_po: Some("CPO-100".into()),
                    order_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    requested_date: NaiveDate::from_ymd_opt(2026, 6, 20),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: bomcad_master::SalesOrderStatus::Confirmed,
                    lines: vec![bomcad_master::SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("DRIFT-V1"),
                        description: "DriftSense".into(),
                        qty_ordered: Decimal::from(5),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(150),
                        requested_date: None,
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: Some("Z2".into()),
                    billing_block: Some("02".into()),
                    credit_status: Some("blocked".into()),
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed SO");

        let mut bus = ProposalBus::new();

        // 1. EcoProposal writes canonical EcoRecord JSON readable by MasterStore::list_ecos.
        let eco_prop = bus
            .propose(
                &db,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Engineering,
                    kind: "eco_proposal".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Rev B flange update".into(),
                    summary: "Increase wall thickness by 0.5 mm".into(),
                    source: ProposalSource::ExternalAgent,
                    required_roles: vec![],
                    payload: json!({
                        "eco_id": "ECO-CANON-01",
                        "part_id": "DRIFT-V1",
                        "from_revision": "A",
                        "to_revision": "B",
                        "reason": "Increase wall thickness by 0.5 mm",
                        "effective_date": "2026-06-15",
                        "bom_changes": [{
                            "action": "add",
                            "component_part_id": "GASKET-V2",
                            "new_qty": "2",
                            "unit": "ea"
                        }]
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("stage eco");
        bus.approve(&db, &eco_prop.id, &eng, Some("Approved".into()))
            .expect("approve eco");
        let exec_eco = bus
            .execute_on_tenant(
                &db,
                None,
                &eco_prop.id,
                &eng,
                ActionSignOff::owner_confirmed(&eng.id),
            )
            .expect("execute eco");
        assert_eq!(exec_eco.status, ProposalStatus::Executed);

        let ecos = db
            .with_reader(|conn| MasterStore::list_ecos(conn, "US01"))
            .expect("list_ecos");
        assert_eq!(ecos.len(), 1);
        assert_eq!(ecos[0].eco_id, "ECO-CANON-01");
        assert_eq!(ecos[0].to_rev.as_str(), "B");
        assert_eq!(ecos[0].bom_changes.len(), 1);
        assert_eq!(ecos[0].bom_changes[0].part_id.as_str(), "GASKET-V2");

        // 2. CreditRelease updates SalesOrderRecord.credit_status = Some("released") + appends audit note.
        let cr_prop = bus
            .propose(
                &db,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Books,
                    kind: "credit_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Release credit hold on SO-REL-100".into(),
                    summary: "Customer wire receipt confirmed".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-REL-100",
                        "reason": "Wire receipt #9941 cleared"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("stage credit_release");
        bus.approve(&db, &cr_prop.id, &acct, None)
            .expect("approve credit_release");
        bus.execute_on_tenant(
            &db,
            None,
            &cr_prop.id,
            &acct,
            ActionSignOff::owner_confirmed(&acct.id),
        )
        .expect("execute credit_release");

        // 3. BlockRelease clears delivery_block & billing_block + appends audit note.
        let br_prop = bus
            .propose(
                &db,
                &agent,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Operations,
                    kind: "block_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Clear delivery and billing blocks on SO-REL-100".into(),
                    summary: "Spec and invoice schedule confirmed".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-REL-100",
                        "block_kind": "both",
                        "reason": "Customer confirmed drawing rev B"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("stage block_release");
        bus.approve(&db, &br_prop.id, &acct, None)
            .expect("approve block_release");
        bus.execute_on_tenant(
            &db,
            None,
            &br_prop.id,
            &acct,
            ActionSignOff::owner_confirmed(&acct.id),
        )
        .expect("execute block_release");

        let so_after = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-REL-100"))
            .expect("get SO")
            .expect("SO exists")
            .data;
        assert_eq!(so_after.credit_status.as_deref(), Some("released"));
        assert_eq!(so_after.delivery_block, None);
        assert_eq!(so_after.billing_block, None);
        assert_eq!(so_after.notes.len(), 2);
        assert_eq!(so_after.notes[0].proposal_id.as_deref(), Some(cr_prop.id.as_str()));
        assert_eq!(so_after.notes[1].proposal_id.as_deref(), Some(br_prop.id.as_str()));
    }

    #[test]
    fn block_and_credit_release_rbac_forbids_sales_rep_and_unblocks_engineer_on_eng_delivery_block() {

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("P100");

        let sales_rep = Actor {
            id: "shari-sales".into(),
            display_name: "Shari Sales".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![plant.clone()],
        };
        let eng = Actor {
            id: "kelly-eng".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![plant.clone()],
        };
        let acct = Actor {
            id: "jerry-acct".into(),
            display_name: "Jerry Accountant".into(),
            roles: vec![Role::Accountant],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![plant.clone()],
        };

        // Ensure default_required_roles for BlockRelease no longer contains Role::SalesRep.
        assert!(
            !ProposalKind::BlockRelease
                .default_required_roles()
                .contains(&Role::SalesRep),
            "BlockRelease default_required_roles must NEVER include SalesRep"
        );

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-RBAC-200".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    customer_id: bomcad_erp_core::CustomerId::new("CUST-1"),
                    customer_po: Some("PO-RBAC-200".into()),
                    order_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    requested_date: Some(NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: bomcad_master::SalesOrderStatus::Confirmed,
                    lines: vec![bomcad_master::SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("VALVE-X1"),
                        description: "Hydraulic Valve".into(),
                        qty_ordered: Decimal::from(4),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(500),
                        requested_date: None,
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: Some("02".into()),
                    billing_block: Some("Z1".into()),
                    credit_status: Some("blocked".into()),
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed SO-RBAC-200");

        let mut bus = ProposalBus::new();
        let ctx = VerificationContext::default();

        // 1. SalesRep attempting to smuggle required_roles: [SalesRep] on BlockRelease -> Unauthorized!
        let smuggle_err = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Operations,
                    kind: "block_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Self-approve delivery block".into(),
                    summary: "Attempting SalesRep bypass".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![Role::SalesRep],
                    payload: json!({
                        "sales_order_id": "SO-RBAC-200",
                        "block_kind": "delivery",
                        "block_scope": "engineering",
                        "reason": "Trying to bypass Engineering"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect_err("SalesRep must NOT be allowed to set required_roles=[SalesRep]");
        assert!(matches!(smuggle_err, ErpError::Unauthorized { .. }));

        // 2. SalesRep CAN stage an engineering delivery BlockRelease request (VKM3 routing),
        //    which automatically assigns required_roles = [Engineer, Admin].
        let eng_blk = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Operations,
                    kind: "block_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Release engineering delivery block 02 on SO-RBAC-200".into(),
                    summary: "CAD drawing rev B verified".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-RBAC-200",
                        "block_kind": "delivery",
                        "block_scope": "engineering",
                        "is_engineering_block": true,
                        "delivery_block_code": "02",
                        "department": "Engineering",
                        "reason": "ECO-104 implemented"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("SalesRep stages engineering BlockRelease request");
        assert_eq!(eng_blk.required_roles, vec![Role::Engineer, Role::Admin]);

        // SalesRep CANNOT approve or execute it (PostInvoice must NEVER bypass!).
        assert!(matches!(
            bus.approve(&db, &eng_blk.id, &sales_rep, None),
            Err(ErpError::Unauthorized { .. })
        ));
        // Accountant CANNOT approve an engineering delivery block without ApproveEco.
        assert!(matches!(
            bus.approve(&db, &eng_blk.id, &acct, None),
            Err(ErpError::Unauthorized { .. })
        ));

        // Role::Engineer CAN BOTH approve AND execute the engineering BlockRelease without 403 deadlock!
        bus.approve(&db, &eng_blk.id, &eng, Some("Drawing released".into()))
            .expect("Engineer approves engineering BlockRelease");
        // SalesRep STILL cannot execute even after Engineer approved!
        assert!(matches!(
            bus.execute_on_tenant(
                &db,
                None,
                &eng_blk.id,
                &sales_rep,
                ActionSignOff::owner_confirmed(&sales_rep.id),
            ),
            Err(ErpError::Unauthorized { .. })
        ));
        let eng_exec = bus
            .execute_on_tenant(
                &db,
                None,
                &eng_blk.id,
                &eng,
                ActionSignOff::owner_confirmed(&eng.id),
            )
            .expect("Engineer executes engineering BlockRelease");
        assert_eq!(eng_exec.status, ProposalStatus::Executed);

        let so_mid = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-RBAC-200"))
            .expect("read SO")
            .expect("SO exists")
            .data;
        assert_eq!(so_mid.delivery_block, None, "delivery_block must be cleared in SQLite");
        assert_eq!(so_mid.billing_block.as_deref(), Some("Z1"), "billing_block stays intact");

        // 3. CreditRelease & billing BlockRelease & PricingApproval:
        //    SalesRep & Engineer are blocked; Accountant cleanly approves & executes!
        let cr_prop = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Books,
                    kind: "credit_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Release credit hold on SO-RBAC-200".into(),
                    summary: "Prepayment confirmed".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-RBAC-200",
                        "reason": "Wire cleared"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("SalesRep stages credit_release request");
        assert!(matches!(
            bus.approve(&db, &cr_prop.id, &sales_rep, None),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.approve(&db, &cr_prop.id, &eng, None),
            Err(ErpError::Unauthorized { .. })
        ));
        bus.approve(&db, &cr_prop.id, &acct, None)
            .expect("Accountant approves credit_release");
        bus.execute_on_tenant(
            &db,
            None,
            &cr_prop.id,
            &acct,
            ActionSignOff::owner_confirmed(&acct.id),
        )
        .expect("Accountant executes credit_release");

        let bill_blk = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Books,
                    kind: "block_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Clear billing block on SO-RBAC-200".into(),
                    summary: "Billing terms signed off".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-RBAC-200",
                        "block_kind": "billing",
                        "reason": "Finance cleared Z1"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("SalesRep stages billing block_release");
        assert!(matches!(
            bus.approve(&db, &bill_blk.id, &sales_rep, None),
            Err(ErpError::Unauthorized { .. })
        ));
        assert!(matches!(
            bus.approve(&db, &bill_blk.id, &eng, None),
            Err(ErpError::Unauthorized { .. })
        ));
        bus.approve(&db, &bill_blk.id, &acct, None)
            .expect("Accountant approves billing block_release");
        bus.execute_on_tenant(
            &db,
            None,
            &bill_blk.id,
            &acct,
            ActionSignOff::owner_confirmed(&acct.id),
        )
        .expect("Accountant executes billing block_release");

        let prc_prop = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Books,
                    kind: "pricing_approval".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Margin floor override on SO-RBAC-200".into(),
                    summary: "Strategic OEM launch discount".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: json!({
                        "sales_order_id": "SO-RBAC-200",
                        "approved_margin_pct": "14.5",
                        "reason": "Approved launch pricing"
                    }),
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("SalesRep stages pricing_approval");
        assert!(matches!(
            bus.approve(&db, &prc_prop.id, &sales_rep, None),
            Err(ErpError::Unauthorized { .. })
        ));
        bus.approve(&db, &prc_prop.id, &acct, None)
            .expect("Accountant approves pricing_approval");
        bus.execute_on_tenant(
            &db,
            None,
            &prc_prop.id,
            &acct,
            ActionSignOff::owner_confirmed(&acct.id),
        )
        .expect("Accountant executes pricing_approval");

        let so_final = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-RBAC-200"))
            .expect("read final SO")
            .expect("SO exists")
            .data;
        assert_eq!(so_final.delivery_block, None);
        assert_eq!(so_final.billing_block, None);
        assert_eq!(so_final.credit_status.as_deref(), Some("released"));
        assert_eq!(so_final.notes.len(), 4);
    }

    #[test]
    fn live_finance_delivery_block_cannot_be_reclassified_by_spoofed_payload_or_review_text() {
        // Part B: "Credit Review", "Finance Review", "AR Review", "Revenue Hold" stay Finance blocks
        assert!(!is_engineering_block_text("Credit Review"));
        assert!(!is_engineering_block_text("Finance Review"));
        assert!(!is_engineering_block_text("AR Review"));
        assert!(!is_engineering_block_text("Revenue Hold"));
        assert!(!is_engineering_block_text("01 Credit Hold"));
        assert!(is_engineering_block_text("02"));
        assert!(is_engineering_block_text("02 - Engineering Hold"));
        assert!(is_engineering_block_text("ECO pending"));
        assert!(is_engineering_block_text("CAD drawing hold"));

        // Part A: Spoofed engineering hints in payload MUST NOT reclassify a live Finance block
        let spoofed_payload = json!({
            "sales_order_id": "SO-FIN-SPOOF-01",
            "block_kind": "delivery",
            "block_scope": "engineering",
            "is_engineering_block": true,
            "department": "Engineering",
            "delivery_block_code": "02",
        });
        assert!(
            !is_engineering_block_release(&spoofed_payload, Some("01 Credit Hold")),
            "live '01 Credit Hold' must NEVER be reclassified as Engineering by spoofed payload"
        );
        assert!(
            !is_engineering_block_release(&spoofed_payload, Some("Credit Review")),
            "live 'Credit Review' must NEVER be reclassified as Engineering by spoofed payload"
        );
        assert!(
            is_engineering_block_release(&spoofed_payload, Some("02")),
            "live '02' remains Engineering"
        );

        // End-to-end execution guard: Engineer CANNOT execute a spoofed engineering BlockRelease
        // against a persisted order carrying live delivery_block = "01 Credit Hold".
        let dir = tempfile::tempdir().expect("tempdir");
        let db = TenantDb::open(dir.path().join("workspace.sqlite")).expect("open tenant db");
        let co = CompanyCode::from("US01");
        let plant = PlantId::new("P100");
        let sales_rep = Actor {
            id: "shari-sales".into(),
            display_name: "Shari Sales".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![plant.clone()],
        };
        let eng = Actor {
            id: "kelly-eng".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![plant.clone()],
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-FIN-SPOOF-01".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    customer_id: bomcad_erp_core::CustomerId::new("CUST-1"),
                    customer_po: Some("PO-FIN-01".into()),
                    order_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    requested_date: Some(NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: bomcad_master::SalesOrderStatus::Confirmed,
                    lines: vec![bomcad_master::SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("VALVE-X1"),
                        description: "Hydraulic Valve".into(),
                        qty_ordered: Decimal::from(2),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(500),
                        requested_date: None,
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: Some("01 Credit Hold".into()),
                    billing_block: None,
                    credit_status: Some("ok".into()),
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed SO-FIN-SPOOF-01");

        let mut bus = ProposalBus::new();
        let ctx = VerificationContext::default();
        let spoofed = bus
            .propose(
                &db,
                &sales_rep,
                StageProposalRequest {
                    id: None,
                    area: WorkspaceArea::Operations,
                    kind: "block_release".into(),
                    company: co.clone(),
                    plant: Some(plant.clone()),
                    title: "Spoofed engineering release on Finance block".into(),
                    summary: "Trying to bypass Finance on 01 Credit Hold".into(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: spoofed_payload,
                    tenant_slug: None,
                },
                &ctx,
            )
            .expect("stage spoofed proposal");
        bus.approve(&db, &spoofed.id, &eng, Some("Attempting eng approval".into()))
            .expect("approve without live db lookup");

        let exec_err = bus
            .execute_on_tenant(
                &db,
                None,
                &spoofed.id,
                &eng,
                ActionSignOff::owner_confirmed(&eng.id),
            )
            .expect_err("Engineer MUST be blocked from executing against live Finance delivery block");
        assert!(matches!(exec_err, ErpError::Unauthorized { .. }));

        let persisted = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-FIN-SPOOF-01"))
            .expect("read SO")
            .expect("SO exists")
            .data;
        assert_eq!(
            persisted.delivery_block.as_deref(),
            Some("01 Credit Hold"),
            "live Finance delivery block must stay intact in SQLite"
        );
    }
}

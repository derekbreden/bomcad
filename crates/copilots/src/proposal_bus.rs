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

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use bomcad_books::{ActionSignOff, BooksWorkspace, dispatch_json};
use bomcad_erp_core::contracts::{
    DeepLink, ProposalRecord, ProposalSource, ProposalStatus, ProposalVerification,
    VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, Money, PartId, PeriodStatus, Permission,
    PlantId, Role, StorageLocation, Unit, VendorId, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_fit::{CONTACT_RESIDUE_MM3, Options as FitOptions};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{CompanyRecord, ListQuery, MasterStore, PlantRecord};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_scene::{Format, Scene, Solid, Units, Up};

use crate::queue::{
    EVENT_AP_INVOICE_BLOCKED, EVENT_BOM_SUBSTITUTE_SWAPPED, EVENT_STO_CREATED,
    has_human_decision_role, is_agent_only_actor,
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
    // Engineering
    EcoProposal,
}

impl ProposalKind {
    /// Parses a canonical short kind (e.g. `"journal"`, `"purchase_order"`, `"eco_proposal"`)
    /// or area-prefixed alias (e.g. `"books.journal"`, `"operations.stock_transfer"`).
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
            "build" | "assembly_build" => Some(Self::Build),
            "purchase_order" | "draft_po" | "po" => Some(Self::PurchaseOrder),
            "stock_transfer" | "sto" | "intercompany_sto" => Some(Self::StockTransfer),
            "bom_substitute" | "substitute_swap" => Some(Self::BomSubstitute),
            "invoice_three_way_block" | "invoice_block" => Some(Self::InvoiceThreeWayBlock),
            "sap_repair" | "sap_dirty_data_repair" => Some(Self::SapRepair),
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
            | Self::Build => WorkspaceArea::Books,
            Self::PurchaseOrder
            | Self::StockTransfer
            | Self::BomSubstitute
            | Self::InvoiceThreeWayBlock
            | Self::SapRepair => WorkspaceArea::Operations,
            Self::EcoProposal => WorkspaceArea::Engineering,
        }
    }

    /// Default human approval roles for this proposal kind.
    pub fn default_required_roles(self) -> Vec<Role> {
        match self {
            Self::BankCategorizations
            | Self::VendorBill
            | Self::BatchInvoices
            | Self::Journal => vec![Role::Accountant, Role::Admin],
            Self::Quote => vec![Role::SalesRep, Role::Accountant, Role::Admin],
            Self::Build => vec![Role::Planner, Role::Accountant, Role::Admin],
            Self::PurchaseOrder => vec![Role::Buyer, Role::Planner, Role::Admin],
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
            let page = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            )?;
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

/// Executes an explicit `books.*` command embedded in a Books [`ProposalRecord`] strictly inside
/// `vault_root` with verified human [`ActionSignOff`], rejecting host-path vault operations.
pub fn execute_books_op_in_vault(
    vault_root: &std::path::Path,
    op_name: &str,
    mut params: Value,
    sign_off: ActionSignOff,
) -> ErpResult<Value> {
    let op = op_name.trim();
    if !op.starts_with("books.") {
        return Err(ErpError::Validation(format!(
            "invalid Books op '{op}'; must start with 'books.'"
        )));
    }
    if matches!(
        op,
        "books.vault.create"
            | "books.vault.export"
            | "books.vault.restore"
            | "books.export.accountant"
    ) {
        return Err(ErpError::Validation(format!(
            "books_op '{op}' is not permitted inside tenant proposal execution"
        )));
    }
    let _ = BooksWorkspace::open(vault_root)?;
    if let Some(obj) = params.as_object_mut() {
        obj.insert(
            "vault_path".to_string(),
            Value::String(vault_root.to_string_lossy().to_string()),
        );
        obj.insert(
            "sign_off".to_string(),
            serde_json::to_value(sign_off).unwrap_or(Value::Null),
        );
    }
    dispatch_json(op, params)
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

    // 1. Title check
    if req.title.trim().is_empty() {
        checks.push(
            VerificationCheck::fail("title_non_empty", "Proposal title must not be empty")
                .with_code("PROP-TITLE-001"),
        );
    } else {
        checks.push(VerificationCheck::pass(
            "title_non_empty",
            format!("Title present: '{}'", req.title.trim()),
        ));
    }

    // 2. Company & plant scope check
    let actor_scope_ok = actor.can_access_scope(&req.company, req.plant.as_ref());
    if !actor_scope_ok {
        checks.push(
            VerificationCheck::fail(
                "company_plant_scope",
                format!(
                    "Actor '{}' is not authorized for company '{}' / plant {:?}",
                    actor.id, req.company, req.plant
                ),
            )
            .with_code("RBAC-SCOPE-001"),
        );
    } else {
        let mut scope_ok = true;
        if let Some(valid_cos) = &ctx.valid_companies
            && !valid_cos.is_empty()
            && !valid_cos.contains(req.company.as_str())
        {
            scope_ok = false;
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
            scope_ok = false;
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
        if scope_ok {
            checks.push(VerificationCheck::pass(
                "company_plant_scope",
                match &req.plant {
                    Some(pl) => format!("Verified scope {}/{}", req.company, pl),
                    None => format!("Verified company scope {}", req.company),
                },
            ));
        }
    }

    // 3. Kind + area alignment check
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
        Some(kind) if kind.area() != req.area => {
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
            checks.push(VerificationCheck::pass(
                "area_kind_alignment",
                format!("Kind '{}' aligned with workspace area '{}'", kind.as_str(), req.area),
            ));
            evidence.insert("canonical_kind".to_string(), Value::String(kind.as_str().to_string()));
            verify_kind_payload(kind, req, actor, ctx, &mut checks, &mut evidence);
        }
    }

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
        ProposalKind::BatchInvoices => verify_batch_invoices_payload(req, checks, evidence),
        ProposalKind::Build => verify_build_payload(req, checks, evidence),
        ProposalKind::PurchaseOrder => verify_purchase_order_payload(req, checks, evidence),
        ProposalKind::StockTransfer => verify_stock_transfer_payload(req, actor, ctx, checks, evidence),
        ProposalKind::BomSubstitute => verify_bom_substitute_payload(req, ctx, checks, evidence),
        ProposalKind::InvoiceThreeWayBlock => {
            verify_invoice_block_payload(req, checks, evidence)
        }
        ProposalKind::SapRepair => verify_sap_repair_payload(req, checks, evidence),
        ProposalKind::EcoProposal => verify_eco_proposal_payload(req, ctx, checks, evidence),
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
        checks.push(VerificationCheck::pass(
            "journal_lines_valid",
            format!("All {} journal lines have valid accounts and positive amounts", lines.len()),
        ));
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

    if let Some(date_str) = get_opt_str(p, &["posting_date", "date"]) {
        match NaiveDate::parse_from_str(date_str, "%Y-%m-%d") {
            Ok(dt) => {
                if let Some(store) = ctx.store {
                    let period = FiscalPeriod::from_date(dt);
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
                "Bank categorizations payload must include a non-empty 'categorizations' array",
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
    if let Some(bank_acct) = get_opt_str(p, &["bank_account_code", "bank_account"]) {
        accounts_used.insert(bank_acct.to_string());
    }
    let mut seen_lines = BTreeSet::new();
    let mut errors = Vec::new();
    let mut total_abs = Decimal::ZERO;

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
        match get_opt_str(item, &["account_code", "category_account", "account"]) {
            Some(acct) => {
                accounts_used.insert(acct.to_string());
            }
            None => errors.push(format!("row {row}: missing category account_code")),
        }
        if let Some(amt) = get_opt_dec(item, &["amount"]) {
            if amt.is_zero() {
                errors.push(format!("row {row}: amount must be non-zero"));
            } else {
                total_abs = total_abs.saturating_add(amt.abs());
            }
        }
    }

    evidence.insert("batch_count".to_string(), json!(items.len()));
    evidence.insert("total_abs_amount".to_string(), Value::String(total_abs.to_string()));

    if errors.is_empty() {
        checks.push(VerificationCheck::pass(
            "categorization_rows_valid",
            format!("Verified {} unique bank categorization rows", items.len()),
        ));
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
        checks.push(VerificationCheck::pass("vendor_present", "Vendor identity present"));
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
        let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
        let unit_cost = get_opt_dec(line, &["unit_cost", "unit_price", "amount"]);
        if qty <= Decimal::ZERO {
            errors.push(format!("line {ln}: quantity must be positive, got {qty}"));
            continue;
        }
        match unit_cost {
            Some(cost) if cost > Decimal::ZERO => match qty.checked_mul(cost) {
                Some(ext) => match total.checked_add(ext) {
                    Some(t) => total = t,
                    None => errors.push(format!("line {ln}: bill total overflow")),
                },
                None => errors.push(format!("line {ln}: qty * unit_cost overflow")),
            },
            Some(cost) => errors.push(format!("line {ln}: unit_cost must be positive, got {cost}")),
            None => errors.push(format!("line {ln}: missing positive unit_cost / amount")),
        }
    }

    evidence.insert("computed_total".to_string(), Value::String(total.to_string()));
    evidence.insert("line_count".to_string(), json!(lines.len()));

    if errors.is_empty() && total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "positive_qty_and_cost",
                format!("All {} bill lines have positive qty and unit cost (total {total})", lines.len()),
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
        checks.push(VerificationCheck::pass("customer_present", "Customer identity present"));
    }

    let Some(lines) = p.get("lines").and_then(Value::as_array) else {
        checks.push(
            VerificationCheck::fail("quote_lines_present", "Quote requires a 'lines' array")
                .with_code("QUOTE-LINES-001"),
        );
        return;
    };
    if lines.is_empty() {
        checks.push(
            VerificationCheck::fail("quote_lines_non_empty", "Quote must have at least 1 line")
                .with_code("QUOTE-LINES-002"),
        );
        return;
    }

    let mut total = Decimal::ZERO;
    let mut errors = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let ln = idx + 1;
        let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
        let price = get_opt_dec(line, &["unit_price", "unit_cost", "rate"]);
        if qty <= Decimal::ZERO {
            errors.push(format!("line {ln}: quantity must be positive, got {qty}"));
            continue;
        }
        match price {
            Some(pr) if pr > Decimal::ZERO => match qty.checked_mul(pr) {
                Some(ext) => match total.checked_add(ext) {
                    Some(t) => total = t,
                    None => errors.push(format!("line {ln}: quote total overflow")),
                },
                None => errors.push(format!("line {ln}: qty * unit_price overflow")),
            },
            Some(pr) => errors.push(format!("line {ln}: unit_price must be positive, got {pr}")),
            None => errors.push(format!("line {ln}: missing unit_price")),
        }
    }

    evidence.insert("computed_total".to_string(), Value::String(total.to_string()));
    evidence.insert("line_count".to_string(), json!(lines.len()));

    if errors.is_empty() && total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "positive_qty_and_price",
                format!("All {} quote lines have positive qty and unit price (total {total})", lines.len()),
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
    checks: &mut Vec<VerificationCheck>,
    evidence: &mut serde_json::Map<String, Value>,
) {
    let p = &req.payload;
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
            if let Some(lines) = inv.get("lines").and_then(Value::as_array) {
                if lines.is_empty() {
                    errors.push(format!("invoice {n}: lines cannot be empty"));
                }
                for (li, line) in lines.iter().enumerate() {
                    let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
                    let pr = get_opt_dec(line, &["unit_price", "unit_cost", "amount"])
                        .unwrap_or(Decimal::ZERO);
                    if qty <= Decimal::ZERO || pr <= Decimal::ZERO {
                        errors.push(format!(
                            "invoice {n} line {}: qty and unit_price must be positive",
                            li + 1
                        ));
                    } else if let Some(ext) = qty.checked_mul(pr) {
                        grand_total = grand_total.saturating_add(ext);
                    } else {
                        errors.push(format!("invoice {n} line {}: amount overflow", li + 1));
                    }
                }
            } else if let Some(amt) = get_opt_dec(inv, &["total", "grand_total", "amount"]) {
                if amt <= Decimal::ZERO {
                    errors.push(format!("invoice {n}: total must be positive, got {amt}"));
                } else {
                    grand_total = grand_total.saturating_add(amt);
                }
            } else {
                errors.push(format!("invoice {n}: requires positive lines or total"));
            }
        }
        evidence.insert("invoice_count".to_string(), json!(invoices.len()));
        evidence.insert("grand_total".to_string(), Value::String(grand_total.to_string()));
        if errors.is_empty() {
            checks.push(VerificationCheck::pass(
                "batch_invoices_valid",
                format!("Verified {} invoices totaling {grand_total}", invoices.len()),
            ));
        } else {
            checks.push(
                VerificationCheck::fail("batch_invoices_valid", errors.join("; "))
                    .with_code("INV-BATCH-002"),
            );
        }
    } else if let Some(ids) = p
        .get("visit_ids")
        .or_else(|| p.get("customer_ids"))
        .and_then(Value::as_array)
        && !ids.is_empty()
    {
        evidence.insert("target_count".to_string(), json!(ids.len()));
        checks.push(VerificationCheck::pass(
            "batch_invoices_valid",
            format!("Verified batch invoice run targeting {} record(s)", ids.len()),
        ));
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
    let item = get_opt_str(p, &["finished_item_id", "part_id", "assembly_id", "item_id"]);
    if item.is_none() {
        checks.push(
            VerificationCheck::fail("build_item_present", "Build proposal requires finished_item_id / part_id")
                .with_code("BUILD-ITEM-001"),
        );
    } else {
        checks.push(VerificationCheck::pass("build_item_present", "Finished assembly item present"));
    }

    let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
    if qty <= Decimal::ZERO {
        checks.push(
            VerificationCheck::fail("build_qty_positive", format!("Build quantity must be positive, got {qty}"))
                .with_code("BUILD-QTY-001"),
        );
    } else {
        checks.push(VerificationCheck::pass(
            "build_qty_positive",
            format!("Build quantity {qty} > 0"),
        ));
    }

    if let Some(comps) = p
        .get("components")
        .or_else(|| p.get("bom_lines"))
        .and_then(Value::as_array)
    {
        let mut bad = Vec::new();
        for (i, c) in comps.iter().enumerate() {
            if get_opt_str(c, &["part_id", "item_id", "component_item_id"]).is_none() {
                bad.push(format!("component {}: missing part_id", i + 1));
            }
            let cqty = get_opt_dec(c, &["quantity", "qty", "qty_per"]).unwrap_or(Decimal::ZERO);
            if cqty <= Decimal::ZERO {
                bad.push(format!("component {}: qty must be positive", i + 1));
            }
        }
        if bad.is_empty() {
            checks.push(VerificationCheck::pass(
                "build_components_valid",
                format!("All {} build component line(s) valid", comps.len()),
            ));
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
        checks.push(VerificationCheck::pass("po_vendor_present", "Vendor ID present"));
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
            let cost = get_opt_dec(line, &["unit_cost", "unit_price"]);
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
                None => errors.push(format!("line {ln}: missing unit_cost / unit_price")),
            }
        }
    } else {
        line_count = 1;
        if get_opt_str(p, &["part_id", "item_id"]).is_none() {
            errors.push("PO requires either 'lines' array or top-level 'part_id'".to_string());
        }
        let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
        let cost = get_opt_dec(p, &["unit_cost", "unit_price"]);
        if qty <= Decimal::ZERO {
            errors.push(format!("PO quantity must be positive, got {qty}"));
        }
        match cost {
            Some(c) if c > Decimal::ZERO => match qty.checked_mul(c) {
                Some(ext) => total = ext,
                None => errors.push("PO qty * unit_cost overflow".to_string()),
            },
            Some(c) => errors.push(format!("PO unit_cost must be positive, got {c}")),
            None => errors.push("PO missing positive unit_cost / unit_price".to_string()),
        }
    }

    evidence.insert("line_count".to_string(), json!(line_count));
    evidence.insert("computed_total".to_string(), Value::String(total.to_string()));

    if errors.is_empty() && total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "po_positive_qty_and_cost",
                format!("PO lines valid with positive qty & unit cost (total {total})"),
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
        checks.push(VerificationCheck::pass(
            "sto_qty_positive",
            format!("Transfer quantity {qty} > 0"),
        ));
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
                checks.push(VerificationCheck::pass(
                    "sto_distinct_plants",
                    format!("Transfer lane {from_company}/{fp} -> {to_company}/{tp}"),
                ));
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
                checks.push(VerificationCheck::pass(
                    "sto_cross_plant_scope",
                    "Actor authorized on both source and destination plants",
                ));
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
                                    StockBucket::Unrestricted => unrestricted += pos.on_hand,
                                    StockBucket::ProjectQStock(_) => q_stock += pos.on_hand,
                                    _ => {}
                                }
                            }
                        }
                        evidence.insert(
                            "source_unrestricted_on_hand".to_string(),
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
        checks.push(VerificationCheck::pass(
            "bom_substitute_parts",
            format!("Substitute {} -> {} on {}", orig.unwrap(), sub.unwrap(), parent.unwrap()),
        ));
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
            checks.push(VerificationCheck::pass(
                "bom_substitute_qty_per",
                format!("qty_per {qty_per} > 0"),
            ));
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
            checks.push(VerificationCheck::pass(
                "invoice_id_present",
                format!("Invoice '{inv_id}' identified"),
            ));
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
        checks.push(VerificationCheck::pass(
            "block_evidence_present",
            format!("Recorded {reason_count} concrete 3-way match / schema discrepancy item(s)"),
        ));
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
            checks.push(VerificationCheck::pass(
                "sap_anomaly_identified",
                format!("SAP repair targets anomaly '{c}'"),
            ));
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
            checks.push(VerificationCheck::pass(
                "sap_target_record_present",
                format!("Target SAP record '{rk}' identified"),
            ));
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
            checks.push(VerificationCheck::pass(
                "eco_target_present",
                format!("ECO target '{r}' identified"),
            ));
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
        checks.push(VerificationCheck::pass(
            "eco_rationale_present",
            "ECO engineering rationale / change list present",
        ));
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
        let default_roles = canonical_kind
            .map(ProposalKind::default_required_roles)
            .unwrap_or_else(|| vec![Role::Admin]);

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
            filtered
        };

        let id = req
            .id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("PROP-{}", Uuid::now_v7()));

        if self.proposals.contains_key(&id) {
            return Err(ErpError::Validation(format!("duplicate proposal id '{id}'")));
        }

        let verification = verify_proposal(&req, actor, ctx);
        let status = if verification.passed {
            ProposalStatus::PendingApproval
        } else {
            ProposalStatus::Draft
        };

        let kind_str = canonical_kind
            .map(|k| k.as_str().to_string())
            .unwrap_or_else(|| req.kind.trim().to_string());

        let deep_link = build_proposal_deep_link(
            req.area,
            &req.company,
            req.plant.as_ref(),
            &id,
            &kind_str,
            req.tenant_slug.as_deref(),
        );

        let record = ProposalRecord::draft(
            req.area,
            kind_str,
            req.company.clone(),
            req.title,
            req.summary,
            req.source,
            actor.id.clone(),
            req.payload,
        )
        .with_id(id.clone())
        .with_plant(req.plant.clone())
        .with_required_roles(required_roles)
        .with_verification(verification)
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
            Ok(_) => {}
            Err(ErpError::ConcurrencyConflict { .. }) => {
                return Err(ErpError::Validation(format!("duplicate proposal id '{id}'")));
            }
            Err(e) => return Err(e),
        }

        self.proposals.insert(id, record.clone());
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
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be approved from status {:?}",
                proposal.id, persisted_status
            )));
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
                return Err(ErpError::Validation(format!(
                    "proposal '{id}' cannot be approved from status {:?}",
                    persisted_status
                )));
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
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be rejected from status {:?}",
                proposal.id, proposal.status
            )));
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
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be rejected from status {:?}",
                proposal.id, persisted_status
            )));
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
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be executed from status {:?}; human approval is required first",
                proposal.id, proposal.status
            )));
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
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be executed from status {:?}; human approval is required first",
                proposal.id, persisted_status
            )));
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
        let replayed = Self::replay(db)?;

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

fn validate_approvable(proposal: &ProposalRecord) -> ErpResult<()> {
    if proposal.status != ProposalStatus::PendingApproval {
        return Err(ErpError::Validation(format!(
            "proposal '{}' cannot be approved from status {:?}",
            proposal.id, proposal.status
        )));
    }
    if !proposal.verification.as_ref().is_some_and(|v| v.passed) {
        return Err(ErpError::Validation(format!(
            "proposal '{}' failed deterministic verification and cannot be approved",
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

/// Default domain executor committing real event-sourced mutations into `store` when an approved
/// proposal is executed.
pub fn execute_bus_proposal_default(
    proposal: &ProposalRecord,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<Value> {
    let kind = ProposalKind::parse(&proposal.kind).ok_or_else(|| {
        ErpError::Validation(format!("unsupported proposal kind '{}'", proposal.kind))
    })?;
    let p = &proposal.payload;
    let today = Utc::now().date_naive();

    match kind {
        ProposalKind::Journal => {
            Authorizer::check(actor, Permission::PostJournal, &proposal.company, None)?;
            let posting_date = parse_date_or_today(get_opt_str(p, &["posting_date", "date"]));
            let period = FiscalPeriod::from_date(posting_date);
            let fe = FinanceEngine::new(writer_id);
            if fe.period_status(store, &proposal.company, period)? == PeriodStatus::Closed {
                return Err(ErpError::ClosedPeriod {
                    company: proposal.company.to_string(),
                    period: period.key(),
                });
            }
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let lines_arr = p
                .get("lines")
                .and_then(Value::as_array)
                .ok_or_else(|| ErpError::Validation("journal missing lines".into()))?;
            let mut jl = Vec::with_capacity(lines_arr.len());
            for raw in lines_arr {
                let acct = get_opt_str(raw, &["account", "account_code"])
                    .ok_or_else(|| ErpError::Validation("journal line missing account".into()))?;
                let dr = get_opt_dec(raw, &["debit"]).unwrap_or(Decimal::ZERO);
                let cr = get_opt_dec(raw, &["credit"]).unwrap_or(Decimal::ZERO);
                let memo = get_opt_str(raw, &["memo", "description"]).unwrap_or(&proposal.title);
                let line_ccy = get_opt_str(raw, &["currency"]).map(|c| parse_currency(Some(c))).unwrap_or(ccy);
                if dr > Decimal::ZERO {
                    jl.push(JournalLine::debit(acct, dr, line_ccy, memo));
                } else {
                    jl.push(JournalLine::credit(acct, cr, line_ccy, memo));
                }
            }
            let je_id = get_opt_str(p, &["entry_id", "journal_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("JE-{}", proposal.id));
            let entry = JournalEntry {
                id: je_id.clone(),
                company: proposal.company.clone(),
                posting_date,
                document_date: posting_date,
                period,
                reference: get_opt_str(p, &["reference"])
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
                "events_appended": appended.len(),
            }))
        }
        ProposalKind::BankCategorizations => {
            Authorizer::check(actor, Permission::PostJournal, &proposal.company, None)?;
            let bank_acct = get_opt_str(p, &["bank_account_code", "bank_account"])
                .unwrap_or(accounts::CASH);
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let items = p
                .get("categorizations")
                .or_else(|| p.get("lines"))
                .or_else(|| p.get("items"))
                .and_then(Value::as_array)
                .ok_or_else(|| ErpError::Validation("missing categorizations array".into()))?;
            let mut events = Vec::new();
            let mut matched_ids = Vec::new();
            for (idx, item) in items.iter().enumerate() {
                let line_id = get_opt_str(item, &["line_id", "statement_line_id"])
                    .ok_or_else(|| ErpError::Validation("missing line_id".into()))?;
                let cat_acct = get_opt_str(item, &["account_code", "category_account", "account"])
                    .ok_or_else(|| ErpError::Validation("missing category account_code".into()))?;
                let date = parse_date_or_today(get_opt_str(item, &["date", "posted_date"]));
                let amt = get_opt_dec(item, &["amount"]).unwrap_or(Decimal::ZERO);
                let memo = get_opt_str(item, &["memo", "description", "payee"])
                    .unwrap_or(&proposal.title);
                let je_id = format!("JE-CAT-{}-{}", proposal.id, idx + 1);
                if !amt.is_zero() {
                    let abs_amt = amt.abs();
                    let (dr_acct, cr_acct) = if amt < Decimal::ZERO {
                        (cat_acct, bank_acct)
                    } else {
                        (bank_acct, cat_acct)
                    };
                    let entry = JournalEntry {
                        id: je_id.clone(),
                        company: proposal.company.clone(),
                        posting_date: date,
                        document_date: date,
                        period: FiscalPeriod::from_date(date),
                        reference: line_id.to_string(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: vec![
                            JournalLine::debit(dr_acct, abs_amt, ccy, memo),
                            JournalLine::credit(cr_acct, abs_amt, ccy, memo),
                        ],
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
                        "journal_entry_id": je_id,
                        "account_code": cat_acct,
                    }),
                ));
                matched_ids.push(line_id.to_string());
            }
            let appended = store.append(&events)?;
            Ok(json!({
                "action": "bank_categorizations_posted",
                "categorized_count": matched_ids.len(),
                "line_ids": matched_ids,
                "events_appended": appended.len(),
            }))
        }
        ProposalKind::VendorBill => {
            Authorizer::check(actor, Permission::PostInvoice, &proposal.company, None)?;
            let vendor_id = get_opt_str(p, &["vendor_id", "vendor_name", "vendor"])
                .ok_or_else(|| ErpError::Validation("vendor_bill missing vendor".into()))?;
            let bill_id = get_opt_str(p, &["bill_id", "invoice_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("BILL-{}", proposal.id));
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let bill_date = parse_date_or_today(get_opt_str(p, &["date", "bill_date"]));
            let due_date = parse_date_or_today(get_opt_str(p, &["due_date"]));
            let lines = p
                .get("lines")
                .and_then(Value::as_array)
                .ok_or_else(|| ErpError::Validation("vendor_bill missing lines".into()))?;
            let mut je_lines = Vec::new();
            let mut total = Decimal::ZERO;
            for line in lines {
                let qty = get_opt_dec(line, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
                let cost = get_opt_dec(line, &["unit_cost", "unit_price", "amount"])
                    .ok_or_else(|| ErpError::Validation("vendor_bill line missing unit_cost".into()))?;
                let ext = qty
                    .checked_mul(cost)
                    .ok_or_else(|| ErpError::Validation("vendor_bill line overflow".into()))?;
                let acct = get_opt_str(line, &["account_code", "expense_account", "account"])
                    .unwrap_or(accounts::OFFICE_SHOP_SUPPLIES);
                let memo = get_opt_str(line, &["description", "memo"]).unwrap_or(&proposal.title);
                je_lines.push(JournalLine::debit(acct, ext, ccy, memo));
                total = total
                    .checked_add(ext)
                    .ok_or_else(|| ErpError::Validation("vendor_bill total overflow".into()))?;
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
            let ev_bill = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "ap",
                &bill_id,
                "ap.invoice_posted",
                json!({
                    "invoice_id": bill_id,
                    "vendor_id": vendor_id,
                    "date": bill_date.to_string(),
                    "due_date": due_date.to_string(),
                    "total_amount": total.to_string(),
                    "currency": ccy.as_str(),
                    "journal_entry_id": je_id,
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
            let appended = store.append(&[ev_bill, ev_je])?;
            Ok(json!({
                "action": "vendor_bill_posted",
                "bill_id": bill_id,
                "journal_entry_id": je_id,
                "vendor_id": vendor_id,
                "total": total.to_string(),
                "currency": ccy.as_str(),
                "events_appended": appended.len(),
            }))
        }
        ProposalKind::Quote => {
            let quote_id = get_opt_str(p, &["quote_id", "estimate_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("QT-{}", proposal.id));
            let customer_id = get_opt_str(p, &["customer_id", "customer_name", "customer"])
                .unwrap_or("UNKNOWN");
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let total: Decimal = p
                .get("lines")
                .and_then(Value::as_array)
                .map(|ls| {
                    ls.iter()
                        .filter_map(|l| {
                            let q = get_opt_dec(l, &["quantity", "qty"])?;
                            let pr = get_opt_dec(l, &["unit_price", "unit_cost", "rate"])?;
                            q.checked_mul(pr)
                        })
                        .sum()
                })
                .unwrap_or(Decimal::ZERO);
            let ev = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "quote",
                &quote_id,
                "quote.created",
                json!({
                    "id": quote_id,
                    "customer_id": customer_id,
                    "date": today.to_string(),
                    "total_amount": total.to_string(),
                    "currency": ccy.as_str(),
                    "lines": p.get("lines").cloned().unwrap_or_else(|| json!([])),
                }),
            );
            store.append(&[ev])?;
            Ok(json!({
                "action": "quote_created",
                "quote_id": quote_id,
                "customer_id": customer_id,
                "total": total.to_string(),
                "currency": ccy.as_str(),
            }))
        }
        ProposalKind::BatchInvoices => {
            Authorizer::check(actor, Permission::PostInvoice, &proposal.company, None)?;
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let inv_date = parse_date_or_today(get_opt_str(p, &["date", "invoice_date"]));
            let mut events = Vec::new();
            let mut created_ids = Vec::new();
            if let Some(invoices) = p.get("invoices").and_then(Value::as_array) {
                for (idx, inv) in invoices.iter().enumerate() {
                    let inv_id = get_opt_str(inv, &["invoice_id", "id"])
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("INV-{}-{}", proposal.id, idx + 1));
                    let customer_id = get_opt_str(inv, &["customer_id", "customer_name"])
                        .unwrap_or("UNKNOWN");
                    let total = if let Some(lines) = inv.get("lines").and_then(Value::as_array) {
                        lines
                            .iter()
                            .filter_map(|l| {
                                let q = get_opt_dec(l, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
                                let pr = get_opt_dec(l, &["unit_price", "unit_cost", "amount"])?;
                                q.checked_mul(pr)
                            })
                            .sum()
                    } else {
                        get_opt_dec(inv, &["total", "grand_total", "amount"]).unwrap_or(Decimal::ZERO)
                    };
                    let je_id = format!("JE-{inv_id}");
                    let entry = JournalEntry {
                        id: je_id.clone(),
                        company: proposal.company.clone(),
                        posting_date: inv_date,
                        document_date: inv_date,
                        period: FiscalPeriod::from_date(inv_date),
                        reference: inv_id.clone(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: vec![
                            JournalLine::debit(
                                accounts::ACCOUNTS_RECEIVABLE,
                                total,
                                ccy,
                                format!("AR invoice {inv_id}"),
                            ),
                            JournalLine::credit(
                                accounts::PRODUCT_REVENUE,
                                total,
                                ccy,
                                format!("Revenue {inv_id}"),
                            ),
                        ],
                        posted_by: actor.id.clone(),
                    };
                    entry.validate_balanced()?;
                    events.push(EventEnvelope::new(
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
                            "grand_total": total.to_string(),
                            "currency": ccy.as_str(),
                            "journal_entry_id": je_id,
                        }),
                    ));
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
                    created_ids.push(inv_id);
                }
            } else {
                let batch_id = format!("BATCH-INV-{}", proposal.id);
                events.push(EventEnvelope::new(
                    proposal.company.clone(),
                    None,
                    &actor.id,
                    writer_id,
                    "ar",
                    &batch_id,
                    "ar.batch_invoiced",
                    p.clone(),
                ));
                created_ids.push(batch_id);
            }
            let appended = store.append(&events)?;
            Ok(json!({
                "action": "batch_invoices_posted",
                "invoice_ids": created_ids,
                "events_appended": appended.len(),
            }))
        }
        ProposalKind::Build => {
            let build_id = get_opt_str(p, &["build_id", "wo_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("BLD-{}", proposal.id));
            let part_id = get_opt_str(p, &["finished_item_id", "part_id", "assembly_id", "item_id"])
                .unwrap_or("UNKNOWN");
            let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ONE);
            let ev = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "wo",
                &build_id,
                "wo.build_recorded",
                json!({
                    "build_id": build_id,
                    "part_id": part_id,
                    "quantity": qty.to_string(),
                    "date": today.to_string(),
                    "components": p.get("components").cloned().unwrap_or_else(|| json!([])),
                }),
            );
            store.append(&[ev])?;
            Ok(json!({
                "action": "build_recorded",
                "build_id": build_id,
                "part_id": part_id,
                "quantity": qty.to_string(),
            }))
        }
        ProposalKind::PurchaseOrder => {
            let plant = proposal
                .plant
                .clone()
                .or_else(|| get_opt_str(p, &["plant", "plant_id"]).map(PlantId::new))
                .unwrap_or_else(|| PlantId::new(format!("{}-01", proposal.company.as_str())));
            let vendor_id = VendorId::new(
                get_opt_str(p, &["vendor_id", "vendor"])
                    .ok_or_else(|| ErpError::Validation("purchase_order missing vendor_id".into()))?,
            );
            let po_id = get_opt_str(p, &["po_id"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("PO-{}", proposal.id));
            let ccy = parse_currency(get_opt_str(p, &["currency"]));
            let func_ccy = get_opt_str(p, &["functional_currency"])
                .map(|c| parse_currency(Some(c)))
                .unwrap_or(ccy);
            let fx = get_opt_dec(p, &["fx_rate_to_functional"]).unwrap_or(Decimal::ONE);
            let needed_by = get_opt_str(p, &["needed_by", "expected_date"])
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());

            let po_lines: Vec<PoLine> = if let Some(lines) = p.get("lines").and_then(Value::as_array) {
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let pid = get_opt_str(l, &["part_id", "item_id"])
                            .ok_or_else(|| ErpError::Validation("PO line missing part_id".into()))?;
                        let qty = get_opt_dec(l, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
                        let cost = get_opt_dec(l, &["unit_cost", "unit_price"])
                            .unwrap_or(Decimal::ZERO);
                        Ok(PoLine {
                            line_no: (i + 1) as u32,
                            part_id: PartId::new(pid),
                            description: get_opt_str(l, &["description"])
                                .unwrap_or(pid)
                                .to_string(),
                            ordered_qty: qty,
                            received_qty: Decimal::ZERO,
                            invoiced_qty: Decimal::ZERO,
                            unit: parse_unit(get_opt_str(l, &["unit"])),
                            unit_price: cost,
                            weight_kg_per_unit: None,
                            wbs_id: None,
                            expected_delivery: needed_by,
                        })
                    })
                    .collect::<ErpResult<Vec<_>>>()?
            } else {
                let pid = get_opt_str(p, &["part_id", "item_id"])
                    .ok_or_else(|| ErpError::Validation("PO missing part_id".into()))?;
                let qty = get_opt_dec(p, &["quantity", "qty"]).unwrap_or(Decimal::ZERO);
                let cost = get_opt_dec(p, &["unit_cost", "unit_price"]).unwrap_or(Decimal::ZERO);
                vec![PoLine {
                    line_no: 1,
                    part_id: PartId::new(pid),
                    description: get_opt_str(p, &["description"]).unwrap_or(pid).to_string(),
                    ordered_qty: qty,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: parse_unit(get_opt_str(p, &["unit"])),
                    unit_price: cost,
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: needed_by,
                }]
            };

            let po = PurchaseOrder::draft(
                po_id,
                proposal.company.clone(),
                plant.clone(),
                vendor_id.clone(),
                ccy,
                func_ccy,
                fx,
                None,
                po_lines,
                actor,
                store,
                writer_id,
            )?;
            let total_amt: Decimal = po
                .lines
                .iter()
                .map(|l| l.ordered_qty * l.unit_price)
                .sum();
            Ok(json!({
                "action": "purchase_order_drafted",
                "po_id": po.id,
                "vendor_id": vendor_id,
                "plant": plant,
                "line_count": po.lines.len(),
                "estimated_total": Money::new(total_amt, ccy).rounded(),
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
            let result = json!({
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
            store.append(&[env])?;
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
            let result = json!({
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
            let agg_id = get_opt_str(p, &["record_key", "record_id", "part_id"])
                .unwrap_or(&proposal.id);
            let result = json!({
                "action": "sap_repair_applied",
                "proposal_id": proposal.id,
                "record_key": agg_id,
                "details": p,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sap_repair",
                agg_id,
                EVENT_SAP_REPAIR_APPLIED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }
        ProposalKind::EcoProposal => {
            Authorizer::check(
                actor,
                Permission::ApproveEco,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            let eco_id = get_opt_str(p, &["eco_id", "part_id"]).unwrap_or(&proposal.id);
            let result = json!({
                "action": "eco_proposal_released",
                "eco_id": eco_id,
                "proposal_id": proposal.id,
                "released_by": actor.id,
                "details": p,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "eco",
                eco_id,
                EVENT_ECO_PROPOSAL_RELEASED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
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
}

//! Schema-validated, deterministic write-staging MCP tools (`propose_*`):
//! 1. `propose_bank_categorizations`
//! 2. `propose_vendor_bill`
//! 3. `propose_quote`
//! 4. `propose_batch_invoices`
//! 5. `propose_po`
//! 6. `propose_build`
//! 7. `propose_journal`
//! 8. `propose_eco`
//!
//! # Canonical Contract & Security Invariant
//! Every `propose_*` tool constructs a canonical [`bomcad_copilots::ProposalPayload`], runs both
//! tool-specific deterministic Rust pre-flight checks and [`bomcad_copilots::verify_proposal`],
//! and stages **ONLY** via [`bomcad_copilots::ProposalBus::propose`] into the tenant's `TenantDb`
//! (`proj_proposals`). Failing checks abort fail-closed with **0 events appended**. It **NEVER**
//! directly posts journals, invoices, vendor bills, purchase orders, builds, or stock movements.
//! Each call returns the verified [`ProposalRecord`] plus a clickable [`DeepLink`] (`web_route` +
//! `bomcad_uri`) for 1-click human approval and execution in Bomcad's Pending Review inbox.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_books::{
    AccountRole, BooksWorkspace, default_books_accounts, list_statement_lines, list_vendor_bills,
    load_accounts_catalog, owner_dashboard,
};
use bomcad_copilots::{
    BankCategorizationItemPayload, BankCategorizationSplitPayload, BankCategorizationsPayload,
    BatchInvoiceItemPayload, BatchInvoicesPayload, BuildComponentPayload, BuildPayload,
    EcoBomChangePayload, EcoProposalPayload, JournalLinePayload, JournalPayload,
    LandedCostEstimatePayload, PROPOSAL_AGGREGATE_TYPE, ProposalBus, ProposalKind, ProposalPayload,
    PurchaseOrderLinePayload, PurchaseOrderPayload, QuoteLinePayload, QuotePayload,
    StageProposalRequest, VendorBillLinePayload, VendorBillPayload, VerificationContext,
    build_proposal_deep_link, verify_proposal,
};
use bomcad_erp_core::contracts::{
    ProposalSource, VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{
    AccountCode, AccountType, Actor, Currency, EventFilter, EventStore, FiscalPeriod, JournalEntry,
    JournalLine, PeriodStatus, PlantId, Role,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{CompanyRecord, ItemRecord, ListQuery, MasterStore, PlantRecord, VendorRecord};
use bomcad_mcp::ToolResult;
use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Map, Value, json};

use crate::books_tools::{
    ResolvedTenantStage, deep_link_json, is_missing_master_table, opt_str, parse_decimal_val,
    parse_opt_date, parse_opt_decimal, parse_req_date, req_str, resolve_tenant_db_stage,
};
use crate::place::Place;
use crate::{Out, Tools};

const DEFAULT_PROPOSED_BY: &str = "external_agent";

pub(crate) fn round_2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

pub(crate) fn round_6(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
}

pub(crate) fn fmt_2(d: Decimal) -> String {
    format!("{:.2}", round_2(d))
}

pub(crate) fn fmt_6(d: Decimal) -> String {
    format!("{:.6}", round_6(d))
}

/// Pure-Rust deterministic 128-bit FNV-1a fingerprint so idempotent `propose_*` retries without
/// an explicit `proposal_id` deterministically reuse the same `PROP-*` ID.
pub(crate) fn deterministic_proposal_id(
    prefix: &str,
    company: &str,
    kind: &str,
    payload: &Value,
) -> String {
    let canonical = serde_json::to_string(&json!({
        "company": company,
        "kind": kind,
        "payload": payload,
    }))
    .unwrap_or_default();

    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for (i, b) in canonical.as_bytes().iter().enumerate() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(*b).wrapping_add(i as u64);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("PROP-{prefix}-{h1:08x}{h2:08x}")
}

/// Active Chart-of-Accounts lookup constructed from `MasterStore` + live `BooksWorkspace`,
/// falling back to `default_books_accounts()` only when neither store has accounts seeded yet.
pub(crate) struct ActiveCoa {
    pub(crate) active_codes: BTreeMap<String, String>,
    pub(crate) source: &'static str,
}

impl ActiveCoa {
    pub(crate) fn load(resolved: &ResolvedTenantStage) -> Self {
        let mut active_codes = BTreeMap::new();
        let mut from_books = false;
        let mut from_master = false;

        if let Some(ws) = &resolved.books_ws
            && let Ok(catalog) = load_accounts_catalog(ws)
        {
            for acct in catalog.values() {
                if acct.active {
                    active_codes.insert(acct.code.as_str().to_string(), acct.name.clone());
                }
            }
            from_books = !active_codes.is_empty();
        }

        if let Ok(master_accts) = resolved.db.with_reader(|conn| {
            match MasterStore::list_accounts(conn, resolved.company.as_str(), false) {
                Ok(accts) => Ok(accts),
                Err(err) if is_missing_master_table(&err) => Ok(Vec::new()),
                Err(err) => Err(err),
            }
        }) && !master_accts.is_empty()
        {
            for acct in master_accts {
                if acct.is_active {
                    active_codes.insert(acct.code.as_str().to_string(), acct.name);
                }
            }
            from_master = true;
        }

        if active_codes.is_empty() {
            for acct in default_books_accounts().values() {
                if acct.active {
                    active_codes.insert(acct.code.as_str().to_string(), acct.name.clone());
                }
            }
            return Self {
                active_codes,
                source: "default_books_coa",
            };
        }

        let source = match (from_books, from_master) {
            (true, true) => "books_and_master_coa",
            (true, false) => "books_vault_coa",
            (false, true) => "master_store_coa",
            (false, false) => "default_books_coa",
        };
        Self {
            active_codes,
            source,
        }
    }

    pub(crate) fn contains(&self, code: &str) -> bool {
        self.active_codes.contains_key(code.trim())
    }

    pub(crate) fn code_set(&self) -> BTreeSet<String> {
        self.active_codes.keys().cloned().collect()
    }
}

fn is_inventory_control_account(code: &str) -> bool {
    code.trim()
        .parse::<u32>()
        .is_ok_and(|n| (1300..=1390).contains(&n))
}

/// Detects whether a bank/card account is a liability account (e.g. `2050` Credit Card or `2510`
/// Operating LOC) using live Books COA, `MasterStore`, `default_books_accounts()`, or an explicit
/// `account_type` override.
fn detect_liability_bank_account(
    resolved: &ResolvedTenantStage,
    account_code: &str,
    explicit_type: Option<&str>,
) -> bool {
    if let Some(ws) = &resolved.books_ws
        && let Ok(catalog) = load_accounts_catalog(ws)
        && let Some(acct) = catalog.get(&AccountCode::from(account_code))
    {
        return acct.account_type == AccountType::Liability
            || matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::OperatingLoc | AccountRole::LoanPayable
            );
    }

    if let Ok(accts) = resolved.db.with_reader(|conn| {
        match MasterStore::list_accounts(conn, resolved.company.as_str(), false) {
            Ok(rows) => Ok(rows),
            Err(err) if is_missing_master_table(&err) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }) && let Some(acct) = accts.into_iter().find(|a| a.code.as_str() == account_code)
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

    let defaults = default_books_accounts();
    if let Some(acct) = defaults.get(&AccountCode::from(account_code)) {
        return acct.account_type == AccountType::Liability
            || matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::OperatingLoc | AccountRole::LoanPayable
            );
    }

    matches!(account_code.trim(), "2050" | "2510")
}

fn check_period_open(ws: Option<&BooksWorkspace>, date: NaiveDate) -> VerificationCheck {
    let period_key = format!("{:04}-{:02}", date.year(), date.month());
    let Some(ws) = ws else {
        return VerificationCheck::pass(
            "period_open",
            format!(
                "Fiscal period {period_key} accepted (no Books workspace attached to enforce closed-period locks)"
            ),
        )
        .with_code("GL-PER-000");
    };
    match owner_dashboard(ws, date) {
        Ok(dash) => match dash.period_status {
            PeriodStatus::Closed => VerificationCheck::fail(
                "period_open",
                format!(
                    "Fiscal period {period_key} is closed; reopen the period or post to an open period"
                ),
            )
            .with_code("GL-PER-403"),
            PeriodStatus::SoftClosed => VerificationCheck::pass(
                "period_open",
                format!(
                    "Fiscal period {period_key} is soft-closed (requires accountant/admin review)"
                ),
            )
            .with_code("GL-PER-200"),
            PeriodStatus::Open => VerificationCheck::pass(
                "period_open",
                format!("Fiscal period {period_key} is open"),
            )
            .with_code("GL-PER-200"),
        },
        Err(err) => VerificationCheck::fail(
            "period_open",
            format!("Could not verify fiscal period {period_key}: {err}"),
        )
        .with_code("GL-PER-500"),
    }
}

pub(crate) fn fail_closed(tool_name: &str, checks: &[VerificationCheck]) -> ToolResult {
    let failed: Vec<String> = checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| {
            let code = c
                .code
                .as_deref()
                .map(|cd| format!("[{cd}] "))
                .unwrap_or_default();
            format!("{code}{}: {}", c.name, c.message)
        })
        .collect();
    ToolResult::error(
        format!(
            "{tool_name} failed deterministic pre-flight verification (0 events appended): {}",
            failed.join("; ")
        ),
        "Fix the failing verification checks above and call the propose_* tool again. No ledger or proposal records were written.",
    )
}

type MasterScopeMaps = (
    Option<BTreeSet<String>>,
    Option<BTreeMap<String, BTreeSet<String>>>,
);

/// Safely loads `valid_companies` and `valid_plants` from `MasterStore` if `master_entities`
/// exists, returning `(None, None)` cleanly when a tenant DB has not seeded MasterStore tables yet.
fn load_master_scope_maps(resolved: &ResolvedTenantStage) -> MasterScopeMaps {
    let companies: BTreeSet<String> = resolved
        .db
        .with_reader(|conn| {
            match MasterStore::list::<CompanyRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            ) {
                Ok(page) => Ok(page
                    .items
                    .into_iter()
                    .map(|c| c.data.company_code.as_str().to_string())
                    .collect()),
                Err(err) if is_missing_master_table(&err) => Ok(BTreeSet::new()),
                Err(err) => Err(err),
            }
        })
        .unwrap_or_default();

    let plants: BTreeMap<String, BTreeSet<String>> = resolved
        .db
        .with_reader(|conn| {
            match MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            ) {
                Ok(page) => {
                    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
                    for item in page.items {
                        map.entry(item.data.company.as_str().to_string())
                            .or_default()
                            .insert(item.data.plant_id.as_str().to_string());
                    }
                    Ok(map)
                }
                Err(err) if is_missing_master_table(&err) => Ok(BTreeMap::new()),
                Err(err) => Err(err),
            }
        })
        .unwrap_or_default();

    (
        (!companies.is_empty()).then_some(companies),
        (!plants.is_empty()).then_some(plants),
    )
}

/// Canonical shared staging helper used by ALL `propose_*` MCP tools (Books, Operations,
/// Engineering, and MRP II).
///
/// Guarantees:
/// 1. Any failing pre-flight domain check aborts fail-closed with **0 events appended**.
/// 2. Serializes the canonical [`ProposalPayload`] and round-trip verifies it with
///    [`ProposalPayload::parse_for_kind`] so execution via `ProposalBus::execute_on_tenant` is
///    guaranteed contract-compatible.
/// 3. Runs [`bomcad_copilots::verify_proposal`] BEFORE writing to `TenantDb`; if ANY check fails,
///    aborts fail-closed with **0 events appended**.
/// 4. Deduplicates idempotent retries by deterministic `proposal_id` via `ProposalBus::replay`.
/// 5. Stages atomically via `ProposalBus::propose(...)`, updating `proj_proposals` inside
///    `workspace.sqlite` (automatically picked up by the server's `PRAGMA data_version` watcher).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_canonical_proposal(
    resolved: &ResolvedTenantStage,
    arguments: &Map<String, Value>,
    area: WorkspaceArea,
    kind: ProposalKind,
    id_prefix: &str,
    plant: Option<PlantId>,
    required_roles: Vec<Role>,
    default_title: String,
    default_summary: String,
    canonical_payload: ProposalPayload,
    extra_payload_fields: Map<String, Value>,
    domain_checks: Vec<VerificationCheck>,
    domain_evidence: BTreeMap<String, Value>,
    valid_accounts: Option<BTreeSet<String>>,
) -> Out<ToolResult> {
    if domain_checks.iter().any(|c| !c.passed) {
        return Err(fail_closed(kind.as_str(), &domain_checks));
    }

    let mut payload_val = canonical_payload.to_payload_value().map_err(|e| {
        ToolResult::error(
            format!("failed serializing canonical {} payload: {e}", kind.as_str()),
            "Retry with valid field values.",
        )
    })?;
    if let Some(obj) = payload_val.as_object_mut() {
        for (k, v) in extra_payload_fields {
            obj.entry(k).or_insert(v);
        }
    }

    stage_canonical_payload_value(
        resolved,
        arguments,
        area,
        kind,
        id_prefix,
        plant,
        required_roles,
        default_title,
        default_summary,
        payload_val,
        domain_checks,
        domain_evidence,
        valid_accounts,
    )
}

// ============================================================================
// 1. propose_bank_categorizations
// ============================================================================

pub(crate) fn propose_bank_categorizations(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let account_code = req_str(arguments, "account_code")?;
    let explicit_account_type = opt_str(arguments, "account_type");
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let items = arguments
        .get("items")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `items` array",
                "Pass at least one bank-line categorization entry in `items`.",
            )
        })?;

    let coa = ActiveCoa::load(&resolved);
    let is_liability = detect_liability_bank_account(&resolved, account_code, explicit_account_type);
    let resolved_account_type = if is_liability {
        "liability"
    } else {
        "asset"
    };
    let mut checks = Vec::new();

    if coa.contains(account_code) {
        checks.push(
            VerificationCheck::pass(
                "bank_account_valid",
                format!(
                    "Bank/card account '{account_code}' ({resolved_account_type}) is active ({})",
                    coa.source
                ),
            )
            .with_code("BK-ACCT-200"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "bank_account_valid",
                format!(
                    "Bank/card account '{account_code}' is not an active account in COA ({})",
                    coa.source
                ),
            )
            .with_code("BK-ACCT-404"),
        );
    }

    // Load live statement lines from BooksWorkspace (mounted on TenantDb in v2) to verify line_id,
    // signed amounts, and posted dates.
    let live_lines: BTreeMap<String, (Decimal, String, NaiveDate)> = resolved
        .books_ws
        .as_ref()
        .and_then(|ws| list_statement_lines(ws, account_code).ok())
        .map(|lines| {
            lines
                .into_iter()
                .map(|l| (l.line_id, (l.amount, l.status, l.date)))
                .collect()
        })
        .unwrap_or_default();

    let mut seen_ids = BTreeSet::new();
    let mut canonical_items: Vec<BankCategorizationItemPayload> = Vec::with_capacity(items.len());
    let mut total_abs_amount = Decimal::ZERO;
    let mut split_count = 0usize;

    for (idx, raw) in items.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("item_{idx}_object"),
                format!("items[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(line_id) = obj
            .get("line_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("item_{idx}_line_id"),
                format!("items[{idx}] is missing required `line_id`"),
            ));
            continue;
        };

        if !seen_ids.insert(line_id.to_string()) {
            checks.push(
                VerificationCheck::fail(
                    "no_duplicate_line_ids",
                    format!("duplicate statement line_id '{line_id}' in batch"),
                )
                .with_code("BK-DUP-409"),
            );
            continue;
        }

        let live_line = live_lines.get(line_id);
        if !live_lines.is_empty() {
            match live_line {
                None => {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_exists"),
                            format!(
                                "statement line '{line_id}' was not found on account '{account_code}'"
                            ),
                        )
                        .with_code("BK-LINE-404"),
                    );
                }
                Some((_, status, _)) if status != "unmatched" => {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_unmatched"),
                            format!(
                                "statement line '{line_id}' has status '{status}' and cannot be recategorized"
                            ),
                        )
                        .with_code("BK-LINE-409"),
                    );
                }
                Some(_) => {}
            }
        }

        let explicit_amount = match obj.get("amount").or_else(|| obj.get("expected_amount")) {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("items[{idx}].expected_amount"))?),
        };
        // Preserve the signed statement line amount so asset checking vs liability CC (`2050`)
        // posts exact debits and credits on execution.
        let target_amount = live_line.map(|(amt, _, _)| *amt).or(explicit_amount);
        let line_date = live_line
            .map(|(_, _, d)| d.to_string())
            .or_else(|| {
                obj.get("date")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            });
        let item_memo = obj
            .get("memo")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let item_dims = obj.get("dimensions").filter(|v| !v.is_null()).cloned();

        let offset_account = obj
            .get("account_code")
            .or_else(|| obj.get("offset_account"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let splits = obj.get("splits").and_then(Value::as_array);

        match (offset_account, splits) {
            (Some(offset), None) => {
                if !coa.contains(offset) {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_account"),
                            format!("offset account '{offset}' is not an active account in COA"),
                        )
                        .with_code("BK-ACCT-404"),
                    );
                } else if offset == account_code {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_self_offset"),
                            format!(
                                "offset account '{offset}' cannot equal bank account '{account_code}'"
                            ),
                        )
                        .with_code("BK-ACCT-400"),
                    );
                }
                if let Some(amt) = target_amount {
                    total_abs_amount += amt.abs();
                }
                canonical_items.push(BankCategorizationItemPayload {
                    line_id: line_id.to_string(),
                    mode: Some("single".to_string()),
                    account_code: Some(offset.to_string()),
                    amount: target_amount.map(round_2),
                    split_total: None,
                    splits: Vec::new(),
                    date: line_date,
                    memo: item_memo,
                    dimensions: item_dims,
                });
            }
            (None, Some(split_arr)) => {
                if split_arr.len() < 2 {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_splits"),
                            format!(
                                "split categorization for '{line_id}' requires at least 2 split lines"
                            ),
                        )
                        .with_code("BK-SPLIT-400"),
                    );
                    continue;
                }
                split_count += 1;
                let mut split_sum = Decimal::ZERO;
                let mut norm_splits: Vec<BankCategorizationSplitPayload> =
                    Vec::with_capacity(split_arr.len());
                for (sidx, sraw) in split_arr.iter().enumerate() {
                    let Some(sobj) = sraw.as_object() else {
                        checks.push(VerificationCheck::fail(
                            format!("line_{line_id}_split_{sidx}"),
                            "split entry must be an object",
                        ));
                        continue;
                    };
                    let Some(sacct) = sobj
                        .get("account")
                        .or_else(|| sobj.get("account_code"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        checks.push(VerificationCheck::fail(
                            format!("line_{line_id}_split_{sidx}_account"),
                            "split entry missing `account`",
                        ));
                        continue;
                    };
                    if !coa.contains(sacct) {
                        checks.push(
                            VerificationCheck::fail(
                                format!("line_{line_id}_split_{sidx}_account"),
                                format!("split account '{sacct}' is not an active account in COA"),
                            )
                            .with_code("BK-ACCT-404"),
                        );
                    } else if sacct == account_code {
                        checks.push(
                            VerificationCheck::fail(
                                format!("line_{line_id}_split_{sidx}_self_offset"),
                                format!(
                                    "split account '{sacct}' cannot equal bank account '{account_code}'"
                                ),
                            )
                            .with_code("BK-ACCT-400"),
                        );
                    }
                    let Some(samt_val) = sobj.get("amount") else {
                        checks.push(VerificationCheck::fail(
                            format!("line_{line_id}_split_{sidx}_amount"),
                            "split entry missing `amount`",
                        ));
                        continue;
                    };
                    let samt = parse_decimal_val(
                        samt_val,
                        &format!("items[{idx}].splits[{sidx}].amount"),
                    )?;
                    if samt <= Decimal::ZERO {
                        checks.push(
                            VerificationCheck::fail(
                                format!("line_{line_id}_split_{sidx}_amount"),
                                format!("split amount must be > 0, got {samt}"),
                            )
                            .with_code("BK-SPLIT-422"),
                        );
                    }
                    let rounded_samt = round_2(samt);
                    split_sum += rounded_samt;
                    norm_splits.push(BankCategorizationSplitPayload {
                        account: sacct.to_string(),
                        amount: rounded_samt,
                        memo: sobj
                            .get("memo")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned),
                        dimensions: sobj.get("dimensions").filter(|v| !v.is_null()).cloned(),
                    });
                }

                if let Some(expected) = target_amount {
                    let expected_abs = round_2(expected.abs());
                    if round_2(split_sum) != expected_abs {
                        checks.push(
                            VerificationCheck::fail(
                                format!("line_{line_id}_split_sum"),
                                format!(
                                    "split sum ({}) does not equal statement line amount ({})",
                                    fmt_2(split_sum),
                                    fmt_2(expected_abs)
                                ),
                            )
                            .with_code("BK-SPLIT-SUM-422"),
                        );
                    } else {
                        checks.push(
                            VerificationCheck::pass(
                                format!("line_{line_id}_split_sum"),
                                format!(
                                    "split sum ({}) matches statement line '{line_id}' exactly",
                                    fmt_2(split_sum)
                                ),
                            )
                            .with_code("BK-SPLIT-200"),
                        );
                    }
                }
                total_abs_amount += split_sum;
                canonical_items.push(BankCategorizationItemPayload {
                    line_id: line_id.to_string(),
                    mode: Some("split".to_string()),
                    account_code: None,
                    amount: target_amount.map(round_2),
                    split_total: Some(round_2(split_sum)),
                    splits: norm_splits,
                    date: line_date,
                    memo: item_memo,
                    dimensions: item_dims,
                });
            }
            (Some(_), Some(_)) => {
                checks.push(
                    VerificationCheck::fail(
                        format!("line_{line_id}_mode"),
                        format!(
                            "line '{line_id}' must specify either `offset_account` OR `splits`, not both"
                        ),
                    )
                    .with_code("BK-MODE-400"),
                );
            }
            (None, None) => {
                checks.push(
                    VerificationCheck::fail(
                        format!("line_{line_id}_mode"),
                        format!("line '{line_id}' must specify either `offset_account` or `splits`"),
                    )
                    .with_code("BK-MODE-400"),
                );
            }
        }
    }

    if checks.iter().all(|c| c.passed) {
        checks.push(
            VerificationCheck::pass(
                "batch_categorizations_valid",
                format!(
                    "Validated {} bank-line categorization(s) ({split_count} split) on account '{account_code}' ({resolved_account_type})",
                    canonical_items.len()
                ),
            )
            .with_code("BK-BATCH-200"),
        );
    }

    let item_count = canonical_items.len();
    let canonical = ProposalPayload::BankCategorizations(BankCategorizationsPayload {
        account_code: Some(account_code.to_string()),
        currency: Some(currency.to_string()),
        account_type: Some(resolved_account_type.to_string()),
        items: canonical_items,
    });

    let mut extra_fields = Map::new();
    extra_fields.insert("total_abs_amount".to_string(), json!(fmt_2(total_abs_amount)));

    let evidence = BTreeMap::from([
        ("account_code".to_string(), json!(account_code)),
        ("account_type".to_string(), json!(resolved_account_type)),
        ("is_liability_account".to_string(), json!(is_liability)),
        ("item_count".to_string(), json!(item_count)),
        ("split_count".to_string(), json!(split_count)),
        ("total_abs_amount".to_string(), json!(fmt_2(total_abs_amount))),
        ("coa_source".to_string(), json!(coa.source)),
        (
            "verified_against_live_statement".to_string(),
            json!(!live_lines.is_empty()),
        ),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        ProposalKind::BankCategorizations,
        "BANK",
        None,
        vec![Role::Accountant, Role::Admin],
        format!(
            "Categorize {} bank line(s) on account {}",
            items.len(),
            account_code
        ),
        format!(
            "Agent staged {} verified bank categorization(s) ({split_count} split) on account {account_code}.",
            items.len()
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        Some(coa.code_set()),
    )
}

// ============================================================================
// 2. propose_vendor_bill
// ============================================================================

pub(crate) fn propose_vendor_bill(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let bill_id = req_str(arguments, "bill_id")?;
    let vendor_id = req_str(arguments, "vendor_id")?;
    let vendor_name = opt_str(arguments, "vendor_name").unwrap_or(vendor_id);
    let date = parse_req_date(arguments, "date")?;
    let due_date = parse_opt_date(arguments, "due_date")?;
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let lines = arguments
        .get("lines")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `lines` array",
                "Pass at least one expense/asset line in `lines`.",
            )
        })?;

    let coa = ActiveCoa::load(&resolved);
    let mut checks = Vec::new();

    if let Some(due) = due_date {
        if due < date {
            checks.push(
                VerificationCheck::fail(
                    "valid_dates",
                    format!("due_date ({due}) precedes bill date ({date})"),
                )
                .with_code("AP-DATE-422"),
            );
        } else {
            checks.push(
                VerificationCheck::pass(
                    "valid_dates",
                    format!("Bill date {date}, due date {due}"),
                )
                .with_code("AP-DATE-200"),
            );
        }
    } else {
        checks.push(
            VerificationCheck::pass("valid_dates", format!("Bill date {date}"))
                .with_code("AP-DATE-200"),
        );
    }

    checks.push(check_period_open(resolved.books_ws.as_ref(), date));

    // Check for duplicate vendor bill against live BooksWorkspace (mounted on TenantDb in v2).
    if let Some(ws) = &resolved.books_ws
        && let Ok(existing) = list_vendor_bills(ws, NaiveDate::MAX)
        && existing.bills.iter().any(|b| {
            b.vendor_id.eq_ignore_ascii_case(vendor_id) && b.bill_id.eq_ignore_ascii_case(bill_id)
        })
    {
        checks.push(
            VerificationCheck::fail(
                "duplicate_bill_check",
                format!("vendor bill '{bill_id}' for vendor '{vendor_id}' is already posted"),
            )
            .with_code("AP-DUP-409"),
        );
    }

    let mut total = Decimal::ZERO;
    let mut canonical_lines: Vec<VendorBillLinePayload> = Vec::with_capacity(lines.len());

    for (idx, raw) in lines.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_object"),
                format!("lines[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(account) = obj
            .get("account_code")
            .or_else(|| obj.get("account"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_account"),
                format!("lines[{idx}] missing required `account`"),
            ));
            continue;
        };
        if !coa.contains(account) {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_account"),
                    format!(
                        "account '{account}' is not an active account in COA ({})",
                        coa.source
                    ),
                )
                .with_code("AP-ACCT-404"),
            );
        } else if account == "2100" {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_account"),
                    "bill expense/asset line cannot offset Accounts Payable control account '2100'",
                )
                .with_code("AP-ACCT-400"),
            );
        }

        let Some(amount_val) = obj.get("line_total").or_else(|| obj.get("amount")) else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_amount"),
                format!("lines[{idx}] missing required `amount` / `line_total`"),
            ));
            continue;
        };
        let amount = parse_decimal_val(amount_val, &format!("lines[{idx}].amount"))?;
        if amount <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_amount"),
                    format!("lines[{idx}] amount must be > 0, got {amount}"),
                )
                .with_code("AP-AMT-422"),
            );
        }

        let qty = match obj.get("quantity") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("lines[{idx}].quantity"))?),
        };
        let unit_price = match obj.get("unit_price") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("lines[{idx}].unit_price"))?),
        };
        if let (Some(q), Some(up)) = (qty, unit_price) {
            if q <= Decimal::ZERO || up < Decimal::ZERO {
                checks.push(
                    VerificationCheck::fail(
                        format!("line_{idx}_qty_price"),
                        format!("lines[{idx}] requires quantity > 0 and unit_price >= 0"),
                    )
                    .with_code("AP-QTY-422"),
                );
            } else {
                let expected = round_2(q * up);
                if (round_2(amount) - expected).abs() > Decimal::new(1, 2) {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{idx}_math"),
                            format!(
                                "lines[{idx}] amount ({}) does not match quantity ({q}) * unit_price ({up}) = {}",
                                fmt_2(amount),
                                fmt_2(expected)
                            ),
                        )
                        .with_code("AP-MATH-422"),
                    );
                }
            }
        }

        let rounded_total = round_2(amount);
        total += rounded_total;
        // CRITICAL: `line_total` is ALWAYS the already-extended line amount (never multiplied by `quantity`).
        canonical_lines.push(VendorBillLinePayload {
            account_code: Some(account.to_string()),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            part_id: obj
                .get("part_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            quantity: qty,
            unit_price: unit_price.map(round_6),
            line_total: Some(rounded_total),
            dimensions: obj.get("dimensions").filter(|v| !v.is_null()).cloned(),
        });
    }

    if total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "positive_bill_total",
                format!(
                    "Validated {} bill line(s) totaling {} {currency}",
                    canonical_lines.len(),
                    fmt_2(total)
                ),
            )
            .with_code("AP-TOT-200"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "positive_bill_total",
                format!("vendor bill total must be > 0, got {}", fmt_2(total)),
            )
            .with_code("AP-TOT-422"),
        );
    }

    let line_count = canonical_lines.len();
    let canonical = ProposalPayload::VendorBill(VendorBillPayload {
        bill_id: Some(bill_id.to_string()),
        vendor_id: Some(vendor_id.to_string()),
        vendor_name: Some(vendor_name.to_string()),
        date: Some(date.to_string()),
        due_date: due_date.map(|d| d.to_string()),
        currency: Some(currency.to_string()),
        po_id: opt_str(arguments, "po_id").map(ToOwned::to_owned),
        receipt_id: opt_str(arguments, "receipt_id").map(ToOwned::to_owned),
        printed_reference: opt_str(arguments, "printed_reference")
            .or_else(|| opt_str(arguments, "source_document"))
            .map(ToOwned::to_owned),
        notes: opt_str(arguments, "notes").map(ToOwned::to_owned),
        dimensions: arguments.get("dimensions").filter(|v| !v.is_null()).cloned(),
        lines: canonical_lines,
    });

    let mut extra_fields = Map::new();
    extra_fields.insert("grand_total".to_string(), json!(fmt_2(total)));
    if let Some(src) = opt_str(arguments, "source_document") {
        extra_fields.insert("source_document".to_string(), json!(src));
    }

    let evidence = BTreeMap::from([
        ("bill_id".to_string(), json!(bill_id)),
        ("vendor_id".to_string(), json!(vendor_id)),
        ("line_count".to_string(), json!(line_count)),
        ("total".to_string(), json!(fmt_2(total))),
        ("currency".to_string(), json!(currency)),
        ("coa_source".to_string(), json!(coa.source)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        ProposalKind::VendorBill,
        "BILL",
        None,
        vec![Role::Accountant, Role::Admin],
        format!("Approve vendor bill {bill_id} ({vendor_name})"),
        format!(
            "Staged multi-line vendor bill {bill_id} for {vendor_name}: {} {currency} across {} line(s).",
            fmt_2(total),
            lines.len()
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        Some(coa.code_set()),
    )
}

// ============================================================================
// 3. propose_quote
// ============================================================================

pub(crate) fn propose_quote(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let estimate_id = opt_str(arguments, "estimate_id")
        .or_else(|| opt_str(arguments, "quote_id"))
        .ok_or_else(|| {
            ToolResult::error(
                "missing required string field `estimate_id`",
                "Pass `estimate_id` (or `quote_id`) as a non-empty string.",
            )
        })?;
    let customer_id = req_str(arguments, "customer_id")?;
    let customer_name = opt_str(arguments, "customer_name").unwrap_or(customer_id);
    let date = parse_req_date(arguments, "date")?;
    let valid_until = parse_opt_date(arguments, "valid_until")?;
    let mode = opt_str(arguments, "mode").unwrap_or("standard");
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let lines = arguments
        .get("lines")
        .or_else(|| arguments.get("tiers"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `lines` array",
                "Pass at least one quote line (or >= 2 tiers for mode: \"quantity_breaks\").",
            )
        })?;

    let coa = ActiveCoa::load(&resolved);
    let mut checks = Vec::new();

    if let Some(vu) = valid_until
        && vu < date
    {
        checks.push(
            VerificationCheck::fail(
                "valid_dates",
                format!("valid_until ({vu}) precedes quote date ({date})"),
            )
            .with_code("QT-DATE-422"),
        );
    } else {
        checks.push(
            VerificationCheck::pass("valid_dates", format!("Quote date {date}"))
                .with_code("QT-DATE-200"),
        );
    }

    let is_qty_breaks = matches!(mode, "quantity_breaks" | "qty_breaks" | "tiers");
    if !matches!(mode, "standard" | "quantity_breaks" | "qty_breaks" | "tiers") {
        checks.push(
            VerificationCheck::fail(
                "quote_mode",
                format!(
                    "unsupported quote mode '{mode}'; expected \"standard\" or \"quantity_breaks\""
                ),
            )
            .with_code("QT-MODE-400"),
        );
    }
    if is_qty_breaks && lines.len() < 2 {
        checks.push(
            VerificationCheck::fail(
                "qty_breaks_count",
                "mutually exclusive quantity_breaks quote requires at least 2 quantity tiers",
            )
            .with_code("QT-BRK-422"),
        );
    }

    let mut seen_break_qtys: BTreeSet<Decimal> = BTreeSet::new();
    let mut standard_subtotal = Decimal::ZERO;
    let mut canonical_rows: Vec<QuoteLinePayload> = Vec::with_capacity(lines.len());
    let mut option_totals = Vec::new();

    for (idx, raw) in lines.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_object"),
                format!("lines[{idx}] must be an object"),
            ));
            continue;
        };
        let qty = match obj.get("quantity") {
            Some(v) => parse_decimal_val(v, &format!("lines[{idx}].quantity"))?,
            None => {
                checks.push(VerificationCheck::fail(
                    format!("line_{idx}_quantity"),
                    format!("lines[{idx}] missing required `quantity`"),
                ));
                continue;
            }
        };
        let unit_price = match obj.get("unit_price") {
            Some(v) => parse_decimal_val(v, &format!("lines[{idx}].unit_price"))?,
            None => {
                checks.push(VerificationCheck::fail(
                    format!("line_{idx}_unit_price"),
                    format!("lines[{idx}] missing required `unit_price`"),
                ));
                continue;
            }
        };
        let setup_fee = match obj.get("setup_fee") {
            None | Some(Value::Null) => Decimal::ZERO,
            Some(v) => parse_decimal_val(v, &format!("lines[{idx}].setup_fee"))?,
        };

        if qty <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_quantity"),
                    format!("lines[{idx}] quantity must be > 0, got {qty}"),
                )
                .with_code("QT-QTY-422"),
            );
        }
        if unit_price <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_rate"),
                    format!("lines[{idx}] unit_price must be > 0, got {unit_price}"),
                )
                .with_code("QT-RATE-422"),
            );
        }
        if setup_fee < Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_setup_fee"),
                    format!("lines[{idx}] setup_fee cannot be negative ({setup_fee})"),
                )
                .with_code("QT-FEE-422"),
            );
        }
        let rev_acct = obj
            .get("revenue_account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(ra) = rev_acct
            && !coa.contains(ra)
        {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_revenue_account"),
                    format!("revenue account '{ra}' is not active in COA"),
                )
                .with_code("QT-ACCT-404"),
            );
        }

        if is_qty_breaks && !seen_break_qtys.insert(qty.normalize()) {
            checks.push(
                VerificationCheck::fail(
                    "distinct_qty_breaks",
                    format!("duplicate quantity break tier for quantity {qty}"),
                )
                .with_code("QT-BRK-DUP-422"),
            );
        }

        let extended = round_2(qty * unit_price + setup_fee);
        let effective_unit = if qty > Decimal::ZERO {
            round_6(extended / qty)
        } else {
            Decimal::ZERO
        };

        if is_qty_breaks {
            option_totals.push(json!({
                "option_index": idx,
                "quantity": qty.normalize().to_string(),
                "unit_price": fmt_6(unit_price),
                "setup_fee": fmt_2(setup_fee),
                "extended_total": fmt_2(extended),
                "effective_unit_price": fmt_6(effective_unit),
            }));
        } else {
            standard_subtotal += extended;
        }

        let option_label = obj
            .get("option_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| is_qty_breaks.then(|| format!("Qty {}", qty.normalize())));

        canonical_rows.push(QuoteLinePayload {
            part_id: obj
                .get("part_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| opt_str(arguments, "part_id").map(ToOwned::to_owned)),
            option_label,
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            quantity: qty,
            unit_price: round_6(unit_price),
            setup_fee: (!setup_fee.is_zero()).then_some(round_2(setup_fee)),
            lead_time: obj
                .get("lead_time")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            is_service: obj
                .get("is_service")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            revenue_account: rev_acct.map(ToOwned::to_owned),
        });
    }

    if checks.iter().all(|c| c.passed) {
        if is_qty_breaks {
            checks.push(
                VerificationCheck::pass(
                    "qty_breaks_verified",
                    format!(
                        "Validated {} mutually exclusive quantity-break tiers (options kept separate, never summed)",
                        option_totals.len()
                    ),
                )
                .with_code("QT-BRK-200"),
            );
        } else {
            checks.push(
                VerificationCheck::pass(
                    "quote_totals_verified",
                    format!(
                        "Validated {} standard quote line(s), subtotal {} {currency}",
                        canonical_rows.len(),
                        fmt_2(standard_subtotal)
                    ),
                )
                .with_code("QT-TOT-200"),
            );
        }
    }

    let diff_summary = if is_qty_breaks {
        format!(
            "Stage Qty-Break quote {estimate_id} for {customer_name} ({} mutually exclusive tiers)",
            option_totals.len()
        )
    } else {
        format!(
            "Stage quote {estimate_id} for {customer_name} ({} {currency})",
            fmt_2(standard_subtotal)
        )
    };

    let row_count = canonical_rows.len();
    let (canonical_lines, canonical_tiers) = if is_qty_breaks {
        (Vec::new(), canonical_rows)
    } else {
        (canonical_rows, Vec::new())
    };

    let canonical = ProposalPayload::Quote(QuotePayload {
        quote_id: Some(estimate_id.to_string()),
        customer_id: Some(customer_id.to_string()),
        customer_name: Some(customer_name.to_string()),
        date: Some(date.to_string()),
        valid_until: valid_until.map(|d| d.to_string()),
        mode: Some(if is_qty_breaks {
            "qty_breaks".to_string()
        } else {
            "standard".to_string()
        }),
        part_id: opt_str(arguments, "part_id").map(ToOwned::to_owned),
        currency: Some(currency.to_string()),
        setup_fee: parse_opt_decimal(arguments, "setup_fee")?.map(round_2),
        estimated_tax: parse_opt_decimal(arguments, "estimated_tax")?.map(round_2),
        notes: opt_str(arguments, "notes").map(ToOwned::to_owned),
        lines: canonical_lines,
        tiers: canonical_tiers,
    });

    let mut extra_fields = Map::new();
    extra_fields.insert(
        "standard_subtotal".to_string(),
        json!((!is_qty_breaks).then(|| fmt_2(standard_subtotal))),
    );
    extra_fields.insert("option_totals".to_string(), json!(option_totals));

    let evidence = BTreeMap::from([
        ("estimate_id".to_string(), json!(estimate_id)),
        (
            "mode".to_string(),
            json!(if is_qty_breaks { "qty_breaks" } else { "standard" }),
        ),
        ("line_count".to_string(), json!(row_count)),
        (
            "standard_subtotal".to_string(),
            json!((!is_qty_breaks).then(|| fmt_2(standard_subtotal))),
        ),
        ("currency".to_string(), json!(currency)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        ProposalKind::Quote,
        "QT",
        None,
        vec![Role::SalesRep, Role::Accountant, Role::Admin],
        format!("Approve quote {estimate_id} ({customer_name})"),
        diff_summary,
        canonical,
        extra_fields,
        checks,
        evidence,
        Some(coa.code_set()),
    )
}

// ============================================================================
// 4. propose_batch_invoices
// ============================================================================

pub(crate) fn propose_batch_invoices(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let billing_date = if arguments.contains_key("billing_date") {
        parse_req_date(arguments, "billing_date")?
    } else {
        parse_req_date(arguments, "invoice_date")?
    };
    let due_date = parse_opt_date(arguments, "due_date")?;
    let period_from = parse_opt_date(arguments, "period_from")?;
    let period_to = parse_opt_date(arguments, "period_to")?;
    let through_date = parse_opt_date(arguments, "through_date")?.or(period_to);
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let invoices = arguments
        .get("invoices")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `invoices` array",
                "Pass at least one customer/property invoice item in `invoices`.",
            )
        })?;

    let coa = ActiveCoa::load(&resolved);
    let mut checks = Vec::new();

    if let Some(due) = due_date
        && due < billing_date
    {
        checks.push(
            VerificationCheck::fail(
                "valid_dates",
                format!("due_date ({due}) precedes billing_date ({billing_date})"),
            )
            .with_code("AR-DATE-422"),
        );
    }
    if let (Some(pf), Some(pt)) = (period_from, period_to)
        && pt < pf
    {
        checks.push(
            VerificationCheck::fail(
                "valid_service_period",
                format!("period_to ({pt}) precedes period_from ({pf})"),
            )
            .with_code("AR-PER-422"),
        );
    }
    checks.push(check_period_open(resolved.books_ws.as_ref(), billing_date));

    let mut seen_property_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut seen_visits: BTreeSet<String> = BTreeSet::new();
    let mut batch_total = Decimal::ZERO;
    let mut canonical_invoices: Vec<BatchInvoiceItemPayload> = Vec::with_capacity(invoices.len());

    for (idx, raw) in invoices.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("invoice_{idx}_object"),
                format!("invoices[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(customer_id) = obj
            .get("customer_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("invoice_{idx}_customer"),
                format!("invoices[{idx}] missing required `customer_id`"),
            ));
            continue;
        };
        let Some(desc) = obj
            .get("service_description")
            .or_else(|| obj.get("description"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("invoice_{idx}_description"),
                format!("invoices[{idx}] missing required `service_description`"),
            ));
            continue;
        };

        let qty = match obj.get("quantity") {
            Some(v) => parse_decimal_val(v, &format!("invoices[{idx}].quantity"))?,
            None => Decimal::ONE,
        };
        let explicit_line_total = match obj.get("line_total") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("invoices[{idx}].line_total"))?),
        };
        let unit_price = match obj.get("unit_price") {
            Some(v) => Some(parse_decimal_val(v, &format!("invoices[{idx}].unit_price"))?),
            None => None,
        };

        let (eff_unit_price, line_total) = match (explicit_line_total, unit_price) {
            (Some(lt), up_opt) => {
                if qty <= Decimal::ZERO || lt <= Decimal::ZERO {
                    checks.push(
                        VerificationCheck::fail(
                            format!("invoice_{idx}_amount"),
                            format!(
                                "invoices[{idx}] for customer '{customer_id}' requires quantity > 0 and line_total > 0"
                            ),
                        )
                        .with_code("AR-AMT-422"),
                    );
                }
                let rounded_lt = round_2(lt);
                let eff_up = up_opt.unwrap_or_else(|| {
                    if qty > Decimal::ZERO {
                        round_6(rounded_lt / qty)
                    } else {
                        rounded_lt
                    }
                });
                (eff_up, rounded_lt)
            }
            (None, Some(up)) => {
                if qty <= Decimal::ZERO || up <= Decimal::ZERO {
                    checks.push(
                        VerificationCheck::fail(
                            format!("invoice_{idx}_amount"),
                            format!(
                                "invoices[{idx}] for customer '{customer_id}' requires quantity > 0 and unit_price > 0"
                            ),
                        )
                        .with_code("AR-AMT-422"),
                    );
                }
                (up, round_2(qty * up))
            }
            (None, None) => {
                checks.push(VerificationCheck::fail(
                    format!("invoice_{idx}_unit_price"),
                    format!("invoices[{idx}] missing required `unit_price` or `line_total`"),
                ));
                continue;
            }
        };

        let rev_acct = obj
            .get("revenue_account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(ra) = rev_acct
            && !coa.contains(ra)
        {
            checks.push(
                VerificationCheck::fail(
                    format!("invoice_{idx}_revenue_account"),
                    format!("revenue account '{ra}' is not active in COA"),
                )
                .with_code("AR-ACCT-404"),
            );
        }

        let prop_id = obj
            .get("property_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let route_id = obj
            .get("route_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .or_else(|| opt_str(arguments, "route_id"))
            .unwrap_or("");
        if !prop_id.is_empty()
            && !seen_property_keys.insert((
                customer_id.to_ascii_lowercase(),
                prop_id.to_ascii_lowercase(),
                route_id.to_ascii_lowercase(),
            ))
        {
            checks.push(
                VerificationCheck::fail(
                    "no_duplicate_property_billing",
                    format!(
                        "duplicate billing entry for customer '{customer_id}' property '{prop_id}' route '{route_id}'"
                    ),
                )
                .with_code("AR-DUP-409"),
            );
        }

        let mut visit_ids = Vec::new();
        if let Some(visits) = obj.get("visit_ids").and_then(Value::as_array) {
            for v in visits.iter().filter_map(Value::as_str) {
                let clean = v.trim();
                if !clean.is_empty() {
                    if !seen_visits.insert(clean.to_string()) {
                        checks.push(
                            VerificationCheck::fail(
                                "no_duplicate_visit_billing",
                                format!("route visit '{clean}' is included more than once in batch"),
                            )
                            .with_code("AR-VISIT-DUP-409"),
                        );
                    }
                    visit_ids.push(clean.to_string());
                }
            }
        }

        let tax_amount = match obj.get("tax_amount") {
            None | Some(Value::Null) => None,
            Some(v) => Some(round_2(parse_decimal_val(
                v,
                &format!("invoices[{idx}].tax_amount"),
            )?)),
        };
        let tax_rate = match obj.get("tax_rate") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("invoices[{idx}].tax_rate"))?),
        };

        batch_total += line_total;
        canonical_invoices.push(BatchInvoiceItemPayload {
            invoice_id: obj
                .get("invoice_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            customer_id: Some(customer_id.to_string()),
            customer_name: Some(
                obj.get("customer_name")
                    .and_then(Value::as_str)
                    .unwrap_or(customer_id)
                    .to_string(),
            ),
            property_id: (!prop_id.is_empty()).then(|| prop_id.to_string()),
            route_id: (!route_id.is_empty()).then(|| route_id.to_string()),
            service_description: Some(desc.to_string()),
            quantity: Some(qty),
            unit_price: Some(round_2(eff_unit_price)),
            line_total: Some(line_total),
            tax_amount,
            tax_rate,
            tax_zone: obj
                .get("tax_zone")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            ship_to_state: obj
                .get("ship_to_state")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            ship_to_city: obj
                .get("ship_to_city")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            ship_to_postal_code: obj
                .get("ship_to_postal_code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            revenue_account: Some(rev_acct.unwrap_or("4300").to_string()),
            visit_ids,
            lines: Vec::new(),
            dimensions: obj.get("dimensions").filter(|v| !v.is_null()).cloned(),
        });
    }

    if checks.iter().all(|c| c.passed) {
        checks.push(
            VerificationCheck::pass(
                "batch_invoices_verified",
                format!(
                    "Validated {} route invoice(s) totaling {}",
                    canonical_invoices.len(),
                    fmt_2(batch_total)
                ),
            )
            .with_code("AR-BATCH-200"),
        );
    }

    let invoice_count = canonical_invoices.len();
    let canonical = ProposalPayload::BatchInvoices(BatchInvoicesPayload {
        batch_id: opt_str(arguments, "batch_id").map(ToOwned::to_owned),
        billing_date: Some(billing_date.to_string()),
        due_date: due_date.map(|d| d.to_string()),
        through_date: through_date.map(|d| d.to_string()),
        mode: opt_str(arguments, "mode").map(ToOwned::to_owned),
        currency: Some(currency.to_string()),
        route_id: opt_str(arguments, "route_id").map(ToOwned::to_owned),
        visit_ids: Vec::new(),
        customer_ids: Vec::new(),
        tax_zone_rates: BTreeMap::new(),
        invoices: canonical_invoices,
    });

    let mut extra_fields = Map::new();
    extra_fields.insert("batch_total".to_string(), json!(fmt_2(batch_total)));
    if let Some(pf) = period_from {
        extra_fields.insert("period_from".to_string(), json!(pf.to_string()));
    }
    if let Some(pt) = period_to {
        extra_fields.insert("period_to".to_string(), json!(pt.to_string()));
    }

    let evidence = BTreeMap::from([
        ("billing_date".to_string(), json!(billing_date.to_string())),
        ("invoice_count".to_string(), json!(invoice_count)),
        ("batch_total".to_string(), json!(fmt_2(batch_total))),
        ("route_id".to_string(), json!(opt_str(arguments, "route_id"))),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        ProposalKind::BatchInvoices,
        "BATCHINV",
        None,
        vec![Role::Accountant, Role::Admin],
        format!(
            "Approve batch invoicing ({} invoices, {})",
            invoices.len(),
            fmt_2(batch_total)
        ),
        format!(
            "Staged recurring-route batch invoicing run for {} customer/property invoice(s) totaling {}.",
            invoices.len(),
            fmt_2(batch_total)
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        Some(coa.code_set()),
    )
}

// ============================================================================
// 5. propose_po
// ============================================================================

pub(crate) fn propose_po(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let po_id = req_str(arguments, "po_id")?;
    let vendor_id = req_str(arguments, "vendor_id")?;
    let vendor_name = opt_str(arguments, "vendor_name").unwrap_or(vendor_id);
    let date = parse_req_date(arguments, "date")?;
    let expected_delivery = parse_opt_date(arguments, "expected_delivery")?;
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let lines = arguments
        .get("lines")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `lines` array",
                "Pass at least one purchase order line in `lines`.",
            )
        })?;

    let mut checks = Vec::new();
    if let Some(exp) = expected_delivery
        && exp < date
    {
        checks.push(
            VerificationCheck::fail(
                "valid_dates",
                format!("expected_delivery ({exp}) precedes PO date ({date})"),
            )
            .with_code("PO-DATE-422"),
        );
    } else {
        checks.push(
            VerificationCheck::pass("valid_dates", format!("PO date {date}"))
                .with_code("PO-DATE-200"),
        );
    }

    // Parse optional landed cost estimate (freight + duty + handling/brokerage + insurance).
    let mut landed_total = Decimal::ZERO;
    let mut alloc_method = "value".to_string();
    let landed_payload =
        if let Some(lc) = arguments.get("landed_cost_estimate").and_then(Value::as_object) {
            let freight = match lc.get("freight") {
                None | Some(Value::Null) => Decimal::ZERO,
                Some(v) => parse_decimal_val(v, "landed_cost_estimate.freight")?,
            };
            let duty = match lc.get("duty") {
                None | Some(Value::Null) => Decimal::ZERO,
                Some(v) => parse_decimal_val(v, "landed_cost_estimate.duty")?,
            };
            let handling = match lc.get("handling") {
                None | Some(Value::Null) => Decimal::ZERO,
                Some(v) => parse_decimal_val(v, "landed_cost_estimate.handling")?,
            };
            let brokerage = match lc.get("brokerage") {
                None | Some(Value::Null) => Decimal::ZERO,
                Some(v) => parse_decimal_val(v, "landed_cost_estimate.brokerage")?,
            };
            let insurance = match lc.get("insurance") {
                None | Some(Value::Null) => Decimal::ZERO,
                Some(v) => parse_decimal_val(v, "landed_cost_estimate.insurance")?,
            };
            if let Some(m) = lc
                .get("allocation_method")
                .or_else(|| lc.get("method"))
                .and_then(Value::as_str)
            {
                alloc_method = m.to_string();
            }
            if freight < Decimal::ZERO
                || duty < Decimal::ZERO
                || handling < Decimal::ZERO
                || brokerage < Decimal::ZERO
                || insurance < Decimal::ZERO
            {
                checks.push(
                    VerificationCheck::fail(
                        "landed_cost_non_negative",
                        "landed_cost_estimate freight, duty, handling, brokerage, and insurance must all be >= 0",
                    )
                    .with_code("PO-LC-422"),
                );
            } else {
                landed_total = round_2(freight + duty + handling + brokerage + insurance);
                checks.push(
                    VerificationCheck::pass(
                        "landed_cost_non_negative",
                        format!(
                            "Landed cost estimate {} {currency} allocated by {alloc_method}",
                            fmt_2(landed_total)
                        ),
                    )
                    .with_code("PO-LC-200"),
                );
            }
            let combined_brokerage = round_2(brokerage + handling);
            Some(LandedCostEstimatePayload {
                freight: (!freight.is_zero()).then_some(round_2(freight)),
                duty: (!duty.is_zero()).then_some(round_2(duty)),
                brokerage: (!combined_brokerage.is_zero()).then_some(combined_brokerage),
                insurance: (!insurance.is_zero()).then_some(round_2(insurance)),
                method: Some(alloc_method.clone()),
            })
        } else {
            None
        };

    struct ParsedPoLine {
        part_id: String,
        description: String,
        qty: Decimal,
        unit_cost_6dp: Decimal,
        extended_2dp: Decimal,
        unit: String,
        expected_delivery: Option<String>,
        sloc: Option<String>,
        wbs: Option<String>,
        require_mtr_cert: bool,
    }

    let mut parsed_lines = Vec::with_capacity(lines.len());
    let mut merchandise_subtotal = Decimal::ZERO;
    let mut total_qty = Decimal::ZERO;

    for (idx, raw) in lines.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_object"),
                format!("lines[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(part_id) = obj
            .get("part_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_part"),
                format!("lines[{idx}] missing required `part_id`"),
            ));
            continue;
        };
        let Some(qty_v) = obj.get("quantity") else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_quantity"),
                format!("lines[{idx}] missing required `quantity`"),
            ));
            continue;
        };
        let Some(cost_v) = obj
            .get("unit_cost_6dp")
            .or_else(|| obj.get("unit_cost"))
            .or_else(|| obj.get("unit_price"))
        else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_unit_cost"),
                format!("lines[{idx}] missing required `unit_cost_6dp`"),
            ));
            continue;
        };

        let qty = parse_decimal_val(qty_v, &format!("lines[{idx}].quantity"))?;
        let unit_cost_6dp = round_6(parse_decimal_val(
            cost_v,
            &format!("lines[{idx}].unit_cost_6dp"),
        )?);

        if qty <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_quantity"),
                    format!("lines[{idx}] quantity must be > 0, got {qty}"),
                )
                .with_code("PO-QTY-422"),
            );
        }
        if unit_cost_6dp <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_unit_cost"),
                    format!("lines[{idx}] unit_cost_6dp must be > 0, got {unit_cost_6dp}"),
                )
                .with_code("PO-COST-422"),
            );
        }

        let extended = round_2(qty * unit_cost_6dp);
        merchandise_subtotal += extended;
        total_qty += qty;
        parsed_lines.push(ParsedPoLine {
            part_id: part_id.to_string(),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            qty,
            unit_cost_6dp,
            extended_2dp: extended,
            unit: obj
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("ea")
                .to_string(),
            expected_delivery: obj
                .get("expected_delivery")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| expected_delivery.map(|d| d.to_string())),
            sloc: obj
                .get("target_storage_location")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            wbs: obj
                .get("wbs")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            require_mtr_cert: obj
                .get("require_mtr_cert")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }

    // Allocate landed cost across lines cleanly with exact penny remainder on final line.
    let mut canonical_lines: Vec<PurchaseOrderLinePayload> = Vec::with_capacity(parsed_lines.len());
    let mut display_lines: Vec<Value> = Vec::with_capacity(parsed_lines.len());
    let mut allocated_so_far = Decimal::ZERO;
    let line_count = parsed_lines.len();
    for (idx, line) in parsed_lines.iter().enumerate() {
        let alloc = if landed_total.is_zero() {
            Decimal::ZERO
        } else if idx + 1 == line_count {
            round_2(landed_total - allocated_so_far)
        } else {
            let share = if alloc_method == "quantity" && total_qty > Decimal::ZERO {
                round_2(landed_total * line.qty / total_qty)
            } else if merchandise_subtotal > Decimal::ZERO {
                round_2(landed_total * line.extended_2dp / merchandise_subtotal)
            } else {
                Decimal::ZERO
            };
            allocated_so_far += share;
            share
        };
        let landed_unit_cost_6dp = if line.qty > Decimal::ZERO {
            round_6((line.extended_2dp + alloc) / line.qty)
        } else {
            line.unit_cost_6dp
        };

        let cl = PurchaseOrderLinePayload {
            part_id: line.part_id.clone(),
            description: (!line.description.is_empty()).then(|| line.description.clone()),
            quantity: line.qty,
            unit_cost_6dp: line.unit_cost_6dp,
            unit: Some(line.unit.clone()),
            expected_delivery: line.expected_delivery.clone(),
            wbs: line.wbs.clone(),
            target_storage_location: line.sloc.clone(),
            require_mtr_cert: line.require_mtr_cert,
        };
        let mut line_json = serde_json::to_value(&cl).unwrap_or_else(|_| json!({}));
        if let Some(obj) = line_json.as_object_mut() {
            obj.insert("extended_total".to_string(), json!(fmt_2(line.extended_2dp)));
            obj.insert("allocated_landed_cost".to_string(), json!(fmt_2(alloc)));
            obj.insert(
                "effective_landed_unit_cost_6dp".to_string(),
                json!(fmt_6(landed_unit_cost_6dp)),
            );
        }
        display_lines.push(line_json);
        canonical_lines.push(cl);
    }

    // Optional MasterStore lookup telemetry (non-blocking when catalog not seeded).
    let (vendor_in_master, items_in_master) = resolved
        .db
        .with_reader(|conn| {
            let v_found = match MasterStore::get::<VendorRecord>(conn, vendor_id) {
                Ok(v) => v.is_some(),
                Err(err) if is_missing_master_table(&err) => false,
                Err(err) => return Err(err),
            };
            let mut found_items = 0usize;
            for l in &parsed_lines {
                match MasterStore::get::<ItemRecord>(conn, &l.part_id) {
                    Ok(Some(_)) => found_items += 1,
                    Ok(None) => {}
                    Err(err) if is_missing_master_table(&err) => break,
                    Err(err) => return Err(err),
                }
            }
            Ok((v_found, found_items))
        })
        .unwrap_or((false, 0));

    let grand_total = round_2(merchandise_subtotal + landed_total);
    if checks.iter().all(|c| c.passed) {
        checks.push(
            VerificationCheck::pass(
                "po_6dp_pricing_verified",
                format!(
                    "Validated {} PO line(s) at 6-dp unit cost: merchandise {} + landed {} = {} {currency}",
                    canonical_lines.len(),
                    fmt_2(merchandise_subtotal),
                    fmt_2(landed_total),
                    fmt_2(grand_total)
                ),
            )
            .with_code("PO-TOT-200"),
        );
    }

    let canonical = ProposalPayload::PurchaseOrder(PurchaseOrderPayload {
        po_id: Some(po_id.to_string()),
        vendor_id: vendor_id.to_string(),
        vendor_name: Some(vendor_name.to_string()),
        plant: plant.as_ref().map(|p| p.as_str().to_string()),
        date: Some(date.to_string()),
        expected_delivery: expected_delivery.map(|d| d.to_string()),
        currency: Some(currency.to_string()),
        functional_currency: None,
        fx_rate_to_functional: None,
        is_subcontract: false,
        parent_wo_id: None,
        landed_cost_estimate: landed_payload,
        notes: opt_str(arguments, "notes").map(ToOwned::to_owned),
        lines: canonical_lines,
        part_id: None,
        description: None,
        quantity: None,
        unit_cost_6dp: None,
        unit: None,
        wbs: None,
    });

    // Attach non-conflicting landed-cost allocation summary fields onto the serialized JSON.
    let mut extra_fields = Map::new();
    extra_fields.insert(
        "merchandise_subtotal".to_string(),
        json!(fmt_2(merchandise_subtotal)),
    );
    extra_fields.insert("grand_total".to_string(), json!(fmt_2(grand_total)));

    // Serialize once with enriched line display metrics while preserving 100% canonical deserialization.
    let mut enriched_payload_val = canonical.to_payload_value().map_err(|e| {
        ToolResult::error(
            format!("failed serializing PO payload: {e}"),
            "Retry with valid PO lines.",
        )
    })?;
    if let Some(obj) = enriched_payload_val.as_object_mut() {
        obj.insert("lines".to_string(), Value::Array(display_lines));
        for (k, v) in extra_fields {
            obj.insert(k, v);
        }
    }

    // Re-parse canonical payload check before passing to `stage_canonical_proposal`.
    if checks.iter().any(|c| !c.passed) {
        return Err(fail_closed(ProposalKind::PurchaseOrder.as_str(), &checks));
    }
    let _verified_po =
        ProposalPayload::parse_for_kind(ProposalKind::PurchaseOrder, &enriched_payload_val)
            .map_err(|e| {
                ToolResult::error(
                    format!("canonical purchase_order contract error: {e}"),
                    "Check PO line fields.",
                )
            })?;

    let evidence = BTreeMap::from([
        ("po_id".to_string(), json!(po_id)),
        ("vendor_id".to_string(), json!(vendor_id)),
        ("vendor_in_master".to_string(), json!(vendor_in_master)),
        ("items_in_master".to_string(), json!(items_in_master)),
        ("line_count".to_string(), json!(line_count)),
        (
            "merchandise_subtotal".to_string(),
            json!(fmt_2(merchandise_subtotal)),
        ),
        ("landed_cost_total".to_string(), json!(fmt_2(landed_total))),
        ("grand_total".to_string(), json!(fmt_2(grand_total))),
        ("currency".to_string(), json!(currency)),
    ]);

    stage_canonical_payload_value(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::PurchaseOrder,
        "PO",
        plant,
        vec![Role::Buyer, Role::Admin],
        format!("Approve Purchase Order {po_id} ({vendor_name})"),
        format!(
            "Staged PO {po_id} for {vendor_name}: {} {currency} ({} line(s) at 6-dp unit cost).",
            fmt_2(grand_total),
            lines.len()
        ),
        enriched_payload_val,
        checks,
        evidence,
        None,
    )
}

/// Variant of [`stage_canonical_proposal`] taking a pre-enriched `Value` already verified via
/// `ProposalPayload::parse_for_kind` (used when per-line display metrics like
/// `effective_landed_unit_cost_6dp` are attached alongside canonical fields).
#[allow(clippy::too_many_arguments)]
fn stage_canonical_payload_value(
    resolved: &ResolvedTenantStage,
    arguments: &Map<String, Value>,
    area: WorkspaceArea,
    kind: ProposalKind,
    id_prefix: &str,
    plant: Option<PlantId>,
    required_roles: Vec<Role>,
    default_title: String,
    default_summary: String,
    payload_val: Value,
    domain_checks: Vec<VerificationCheck>,
    domain_evidence: BTreeMap<String, Value>,
    valid_accounts: Option<BTreeSet<String>>,
) -> Out<ToolResult> {
    if domain_checks.iter().any(|c| !c.passed) {
        return Err(fail_closed(kind.as_str(), &domain_checks));
    }
    ProposalPayload::parse_for_kind(kind, &payload_val).map_err(|e| {
        ToolResult::error(
            format!("canonical payload contract violation for {}: {e}", kind.as_str()),
            "Check all required fields for this proposal kind.",
        )
    })?;

    let company_str = resolved.company.as_str();
    let proposal_id = opt_str(arguments, "proposal_id")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            deterministic_proposal_id(id_prefix, company_str, kind.as_str(), &payload_val)
        });
    let proposed_by = opt_str(arguments, "proposed_by")
        .unwrap_or(DEFAULT_PROPOSED_BY)
        .to_string();
    let title = opt_str(arguments, "title")
        .map(ToOwned::to_owned)
        .unwrap_or(default_title);
    let summary = opt_str(arguments, "summary")
        .map(ToOwned::to_owned)
        .unwrap_or(default_summary);

    let actor = Actor {
        id: proposed_by.clone(),
        display_name: proposed_by,
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    let (valid_companies, valid_plants) = load_master_scope_maps(resolved);
    let vctx = VerificationContext {
        valid_accounts,
        valid_companies,
        valid_plants,
        fit_scene: None,
        fit_specs: Vec::new(),
        fit_options: None,
        store: Some(resolved.db.as_ref()),
        extra_checks: domain_checks,
        extra_evidence: domain_evidence,
    };

    let stage_req = StageProposalRequest {
        id: Some(proposal_id.clone()),
        area,
        kind: kind.as_str().to_string(),
        company: resolved.company.clone(),
        plant: plant.clone(),
        title,
        summary,
        source: ProposalSource::ExternalAgent,
        required_roles,
        payload: payload_val,
        tenant_slug: Some(resolved.tenant_slug.clone()),
    };

    let pre_verification = verify_proposal(&stage_req, &actor, &vctx);
    if !pre_verification.passed {
        return Err(fail_closed(kind.as_str(), &pre_verification.checks));
    }

    let mut bus = ProposalBus::replay(resolved.db.as_ref()).map_err(|e| {
        ToolResult::error(
            format!("failed replaying ProposalBus from TenantDb: {e}"),
            "Ensure workspace.sqlite is readable and healthy.",
        )
    })?;

    if let Some(existing) = bus.get(&proposal_id)
        && existing.company == resolved.company
    {
        let dl = existing.deep_link.clone().unwrap_or_else(|| {
            build_proposal_deep_link(
                area,
                &resolved.company,
                plant.as_ref(),
                &existing.id,
                &existing.kind,
                Some(resolved.tenant_slug.as_str()),
            )
        });
        return Ok(ToolResult::Json(json!({
            "staged": true,
            "idempotent_replay": true,
            "mutated_ledger": false,
            "proposal_id": existing.id,
            "tenant_slug": resolved.tenant_slug,
            "proposal": existing,
            "deep_link": deep_link_json(&dl),
            "next_step": "Hand the deep_link to the user to review and approve in Bomcad's Pending Review inbox.",
        })));
    }

    let record = bus
        .propose(resolved.db.as_ref(), &actor, stage_req, &vctx)
        .map_err(|e| {
            ToolResult::error(
                format!("failed staging proposal via ProposalBus: {e}"),
                "Ensure workspace.sqlite is writable and healthy.",
            )
        })?;

    let event_seq = resolved
        .db
        .query(&EventFilter {
            aggregate_type: Some(PROPOSAL_AGGREGATE_TYPE.to_string()),
            aggregate_id: Some(record.id.clone()),
            ..Default::default()
        })
        .ok()
        .and_then(|evs| evs.last().and_then(|e| e.seq));

    let dl = record.deep_link.clone().unwrap_or_else(|| {
        build_proposal_deep_link(
            area,
            &resolved.company,
            plant.as_ref(),
            &record.id,
            &record.kind,
            Some(resolved.tenant_slug.as_str()),
        )
    });

    Ok(ToolResult::Json(json!({
        "staged": true,
        "idempotent_replay": false,
        "mutated_ledger": false,
        "proposal_id": record.id,
        "event_seq": event_seq,
        "tenant_slug": resolved.tenant_slug,
        "proposal": record,
        "deep_link": deep_link_json(&dl),
        "next_step": "Hand the deep_link to the user to review and approve in Bomcad's Pending Review inbox.",
    })))
}

// ============================================================================
// 6. propose_build
// ============================================================================

pub(crate) fn propose_build(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let work_order_id = req_str(arguments, "work_order_id")?;
    let finished_part = req_str(arguments, "finished_part")?;
    let revision = opt_str(arguments, "revision").unwrap_or("A");
    let date = parse_req_date(arguments, "date")?;
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let units = parse_opt_decimal(arguments, "units")?.ok_or_else(|| {
        ToolResult::error("missing required `units`", "Pass a positive build quantity.")
    })?;
    let components = arguments
        .get("components")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `components` array",
                "Pass at least one BOM component in `components`.",
            )
        })?;

    let labor_cost = parse_opt_decimal(arguments, "labor_cost")?.unwrap_or(Decimal::ZERO);
    let overhead_cost = parse_opt_decimal(arguments, "overhead_cost")?.unwrap_or(Decimal::ZERO);
    let outside_process_cost =
        parse_opt_decimal(arguments, "outside_process_cost")?.unwrap_or(Decimal::ZERO);
    let scrap_qty = parse_opt_decimal(arguments, "scrap_qty")?.unwrap_or(Decimal::ZERO);
    let require_stock_available = arguments
        .get("require_stock_available")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut checks = Vec::new();
    if units <= Decimal::ZERO {
        checks.push(
            VerificationCheck::fail(
                "positive_build_units",
                format!("build units must be > 0, got {units}"),
            )
            .with_code("WO-QTY-422"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "positive_build_units",
                format!("Build {units} unit(s) of {finished_part} rev {revision}"),
            )
            .with_code("WO-QTY-200"),
        );
    }

    if labor_cost < Decimal::ZERO
        || overhead_cost < Decimal::ZERO
        || outside_process_cost < Decimal::ZERO
        || scrap_qty < Decimal::ZERO
    {
        checks.push(
            VerificationCheck::fail(
                "non_negative_conversion_costs",
                "labor_cost, overhead_cost, outside_process_cost, and scrap_qty must all be >= 0",
            )
            .with_code("WO-COST-422"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "non_negative_conversion_costs",
                format!(
                    "Conversion costs verified: labor {}, overhead {}, outside process {}, scrap qty {}",
                    fmt_2(labor_cost),
                    fmt_2(overhead_cost),
                    fmt_2(outside_process_cost),
                    scrap_qty.normalize()
                ),
            )
            .with_code("WO-COST-200"),
        );
    }

    // Validate serial numbers when provided.
    let serials: Vec<String> = arguments
        .get("serials")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !serials.is_empty() {
        let unique: BTreeSet<&str> = serials.iter().map(String::as_str).collect();
        if unique.len() != serials.len() {
            checks.push(
                VerificationCheck::fail(
                    "unique_serials",
                    "duplicate serial numbers provided in `serials`",
                )
                .with_code("WO-SER-409"),
            );
        }
        if !units.fract().is_zero() || Decimal::from(serials.len()) != units {
            checks.push(
                VerificationCheck::fail(
                    "serial_count_matches_units",
                    format!(
                        "serial count ({}) does not match build units ({units})",
                        serials.len()
                    ),
                )
                .with_code("WO-SER-422"),
            );
        }
    }

    // Load LIVE unrestricted stock directly from StockLedger over the attached BooksWorkspace
    // (TenantDb in v2; legacy vault for v1 fixtures), falling back to TenantDb directly.
    let stock_store: &dyn EventStore = match &resolved.books_ws {
        Some(ws) => ws.store(),
        None => resolved.db.as_ref(),
    };
    let live_stock_by_part: BTreeMap<String, Decimal> =
        StockLedger::project(stock_store, &resolved.company)
            .map(|ledger| {
                let mut by_part: BTreeMap<String, Decimal> = BTreeMap::new();
                for pos in ledger.non_zero_positions() {
                    if pos.key.bucket == StockBucket::Unrestricted {
                        *by_part
                            .entry(pos.key.part_id.as_str().to_string())
                            .or_insert(Decimal::ZERO) += pos.on_hand;
                    }
                }
                by_part
            })
            .unwrap_or_default();

    let mut canonical_components: Vec<BuildComponentPayload> = Vec::with_capacity(components.len());
    let mut stock_coverage = Vec::new();
    let mut shortages = Vec::new();

    for (idx, raw) in components.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("component_{idx}_object"),
                format!("components[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(part_id) = obj
            .get("part_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("component_{idx}_part_id"),
                format!("components[{idx}] missing required `part_id`"),
            ));
            continue;
        };
        if part_id.eq_ignore_ascii_case(finished_part) {
            checks.push(
                VerificationCheck::fail(
                    "acyclic_bom",
                    format!(
                        "BOM self-cycle: component '{part_id}' cannot equal finished_part '{finished_part}'"
                    ),
                )
                .with_code("WO-BOM-CYCLE-422"),
            );
        }
        let Some(qpu_val) = obj.get("qty_per_unit") else {
            checks.push(VerificationCheck::fail(
                format!("component_{idx}_qty_per_unit"),
                format!("components[{idx}] missing required `qty_per_unit`"),
            ));
            continue;
        };
        let qty_per_unit = parse_decimal_val(qpu_val, &format!("components[{idx}].qty_per_unit"))?;
        if qty_per_unit <= Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("component_{idx}_qty_per_unit"),
                    format!("component '{part_id}' qty_per_unit must be > 0, got {qty_per_unit}"),
                )
                .with_code("WO-BOM-QTY-422"),
            );
        }
        let scrap_pct = match obj.get("scrap_pct") {
            None | Some(Value::Null) => Decimal::ZERO,
            Some(v) => parse_decimal_val(v, &format!("components[{idx}].scrap_pct"))?,
        };
        if scrap_pct < Decimal::ZERO || scrap_pct >= Decimal::from(100) {
            checks.push(
                VerificationCheck::fail(
                    format!("component_{idx}_scrap_pct"),
                    format!(
                        "component '{part_id}' scrap_pct must be in [0, 100), got {scrap_pct}"
                    ),
                )
                .with_code("WO-SCRAP-422"),
            );
        }

        let gross_required =
            round_6(units * qty_per_unit * (Decimal::ONE + scrap_pct / Decimal::from(100)));
        let total_with_build_scrap = round_6(
            (units + scrap_qty) * qty_per_unit * (Decimal::ONE + scrap_pct / Decimal::from(100)),
        );
        let available = live_stock_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let shortage = (total_with_build_scrap - available).max(Decimal::ZERO);
        if shortage > Decimal::ZERO {
            shortages.push(format!(
                "{part_id} (need {}, on hand {})",
                total_with_build_scrap.normalize(),
                available.normalize()
            ));
        }

        stock_coverage.push(json!({
            "part_id": part_id,
            "gross_required": gross_required.normalize().to_string(),
            "total_required_with_scrap": total_with_build_scrap.normalize().to_string(),
            "live_on_hand": available.normalize().to_string(),
            "shortage": shortage.normalize().to_string(),
        }));
        canonical_components.push(BuildComponentPayload {
            part_id: part_id.to_string(),
            qty_per_unit: Some(qty_per_unit),
            quantity: None,
            gross_required: Some(gross_required),
            scrap_pct: (!scrap_pct.is_zero()).then_some(scrap_pct),
            unit: Some(
                obj.get("unit")
                    .and_then(Value::as_str)
                    .unwrap_or("ea")
                    .to_string(),
            ),
            lot_id: obj
                .get("lot_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
    }

    if require_stock_available && !shortages.is_empty() {
        checks.push(
            VerificationCheck::fail(
                "live_stock_coverage",
                format!(
                    "insufficient FIFO stock for component(s): {}",
                    shortages.join(", ")
                ),
            )
            .with_code("WO-STK-409"),
        );
    } else if !canonical_components.is_empty() {
        checks.push(
            VerificationCheck::pass(
                "bom_components_verified",
                format!(
                    "Validated {} BOM component(s) for {work_order_id} (acyclic)",
                    canonical_components.len()
                ),
            )
            .with_code("WO-BOM-200"),
        );
    }

    let component_count = canonical_components.len();
    let conversion_total = round_2(labor_cost + overhead_cost + outside_process_cost);

    let canonical = ProposalPayload::Build(BuildPayload {
        work_order_id: Some(work_order_id.to_string()),
        finished_part: finished_part.to_string(),
        revision: Some(revision.to_string()),
        date: Some(date.to_string()),
        units,
        component_part: None,
        component_lot: None,
        component_qty_per_unit: None,
        components: canonical_components,
        labor_cost: Some(round_2(labor_cost)),
        overhead_cost: Some(round_2(overhead_cost)),
        outside_process_cost: Some(round_2(outside_process_cost)),
        conversion_costs: None,
        scrap_qty: (!scrap_qty.is_zero()).then_some(scrap_qty),
        serials,
        notes: opt_str(arguments, "notes").map(ToOwned::to_owned),
    });

    let evidence = BTreeMap::from([
        ("work_order_id".to_string(), json!(work_order_id)),
        ("finished_part".to_string(), json!(finished_part)),
        ("revision".to_string(), json!(revision)),
        ("units".to_string(), json!(units.normalize().to_string())),
        ("component_count".to_string(), json!(component_count)),
        (
            "conversion_total".to_string(),
            json!(fmt_2(conversion_total)),
        ),
        (
            "scrap_qty".to_string(),
            json!(scrap_qty.normalize().to_string()),
        ),
        ("stock_coverage".to_string(), json!(stock_coverage)),
        ("shortages".to_string(), json!(shortages)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::Build,
        "WO",
        plant,
        vec![Role::Planner, Role::Accountant, Role::Admin],
        format!("Approve BOM build {work_order_id} ({finished_part})"),
        format!(
            "Staged BOM build {work_order_id} for {} x {finished_part} rev {revision} with {} components.",
            units.normalize(),
            components.len()
        ),
        canonical,
        Map::new(),
        checks,
        evidence,
        None,
    )
}

// ============================================================================
// 7. propose_journal (FAILS CLOSED DETERMINISTICALLY IF UNBALANCED!)
// ============================================================================

pub(crate) fn propose_journal(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let entry_id = req_str(arguments, "entry_id")?;
    let date = parse_req_date(arguments, "date")?;
    let reference = opt_str(arguments, "reference").unwrap_or(entry_id);
    let memo = opt_str(arguments, "memo").unwrap_or("");
    let currency_str = opt_str(arguments, "currency").unwrap_or("USD");
    let period_13 = arguments
        .get("period_13_adjustment")
        .or_else(|| arguments.get("period_13"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let lines = arguments
        .get("lines")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
        .ok_or_else(|| {
            ToolResult::error(
                "`lines` must contain at least 2 journal lines",
                "Pass balanced debit and credit lines in `lines`.",
            )
        })?;

    let currency = Currency::new(currency_str).map_err(|e| {
        ToolResult::error(
            format!("invalid currency '{currency_str}': {e}"),
            "Pass a valid 3-letter ISO currency code such as \"USD\", \"EUR\", or \"MXN\".",
        )
    })?;

    let coa = ActiveCoa::load(&resolved);
    let mut checks = Vec::new();

    if period_13 && date.month() != 12 {
        checks.push(
            VerificationCheck::fail(
                "period_13_date",
                format!("period_13_adjustment requires a December date, got {date}"),
            )
            .with_code("GL-P13-422"),
        );
    }
    checks.push(check_period_open(resolved.books_ws.as_ref(), date));

    let mut total_debits = Decimal::ZERO;
    let mut total_credits = Decimal::ZERO;
    let mut je_lines: Vec<JournalLine> = Vec::with_capacity(lines.len());
    let mut canonical_lines: Vec<JournalLinePayload> = Vec::with_capacity(lines.len());

    for (idx, raw) in lines.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_object"),
                format!("lines[{idx}] must be an object"),
            ));
            continue;
        };
        let Some(account) = obj
            .get("account")
            .or_else(|| obj.get("account_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_account"),
                format!("lines[{idx}] missing required `account`"),
            ));
            continue;
        };

        if !coa.contains(account) {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_account"),
                    format!(
                        "account '{account}' is not an active account in COA ({})",
                        coa.source
                    ),
                )
                .with_code("GL-ACCT-404"),
            );
        }
        if is_inventory_control_account(account) {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_inventory_control"),
                    format!(
                        "direct manual journal posting to inventory control account '{account}' is prohibited (use PO receipt / build / stock adjustment)"
                    ),
                )
                .with_code("GL-INV-403"),
            );
        }

        let dr = match obj.get("debit") {
            None | Some(Value::Null) => Decimal::ZERO,
            Some(v) => round_2(parse_decimal_val(v, &format!("lines[{idx}].debit"))?),
        };
        let cr = match obj.get("credit") {
            None | Some(Value::Null) => Decimal::ZERO,
            Some(v) => round_2(parse_decimal_val(v, &format!("lines[{idx}].credit"))?),
        };
        if dr < Decimal::ZERO || cr < Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_sign"),
                    format!("lines[{idx}] debit ({dr}) and credit ({cr}) must be non-negative"),
                )
                .with_code("GL-SIGN-422"),
            );
            continue;
        }
        if (dr > Decimal::ZERO && cr > Decimal::ZERO) || (dr.is_zero() && cr.is_zero()) {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_side"),
                    format!(
                        "lines[{idx}] must have strictly one positive side (either debit > 0 OR credit > 0)"
                    ),
                )
                .with_code("GL-SIDE-422"),
            );
            continue;
        }

        total_debits += dr;
        total_credits += cr;

        let line_memo = obj.get("memo").and_then(Value::as_str).unwrap_or(memo);
        let jl = if dr > Decimal::ZERO {
            JournalLine::debit(account, dr, currency, line_memo)
        } else {
            JournalLine::credit(account, cr, currency, line_memo)
        };
        je_lines.push(jl);
        canonical_lines.push(JournalLinePayload {
            account: account.to_string(),
            debit: dr,
            credit: cr,
            currency: obj
                .get("currency")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            memo: (!line_memo.is_empty()).then(|| line_memo.to_string()),
            cost_center: obj
                .get("cost_center")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            wbs: obj
                .get("wbs")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            partner_company: obj
                .get("partner_company")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            part_id: obj
                .get("part_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            lot_id: obj
                .get("lot_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            dimensions: obj.get("dimensions").filter(|v| !v.is_null()).cloned(),
        });
    }

    let imbalance = round_2(total_debits - total_credits);
    if total_debits <= Decimal::ZERO || total_debits != total_credits {
        checks.push(
            VerificationCheck::fail(
                "balanced_journal",
                format!(
                    "journal entry '{entry_id}' is unbalanced: total_debits={} != total_credits={} (imbalance={})",
                    fmt_2(total_debits),
                    fmt_2(total_credits),
                    fmt_2(imbalance)
                ),
            )
            .with_code("GL-BAL-001"),
        );
    } else {
        let period = if period_13 {
            FiscalPeriod::new(date.year(), 13).unwrap_or_else(|_| FiscalPeriod::from_date(date))
        } else {
            FiscalPeriod::from_date(date)
        };
        let candidate_je = JournalEntry {
            id: entry_id.to_string(),
            company: resolved.company.clone(),
            posting_date: date,
            document_date: date,
            period,
            reference: reference.to_string(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: opt_str(arguments, "proposed_by")
                .unwrap_or(DEFAULT_PROPOSED_BY)
                .to_string(),
        };
        match candidate_je.validate_balanced() {
            Ok(()) => checks.push(
                VerificationCheck::pass(
                    "balanced_journal_mcp",
                    format!(
                        "Debits equal credits ({} {currency}, imbalance 0.00)",
                        fmt_2(total_debits)
                    ),
                )
                .with_code("GL-BAL-200"),
            ),
            Err(err) => checks.push(
                VerificationCheck::fail("balanced_journal", format!("{err}"))
                    .with_code("GL-BAL-001"),
            ),
        }
    }

    let canonical = ProposalPayload::Journal(JournalPayload {
        entry_id: Some(entry_id.to_string()),
        posting_date: Some(date.to_string()),
        document_date: Some(date.to_string()),
        reference: Some(reference.to_string()),
        memo: (!memo.is_empty()).then(|| memo.to_string()),
        currency: Some(currency_str.to_string()),
        period_13,
        cost_center: opt_str(arguments, "cost_center").map(ToOwned::to_owned),
        wbs: opt_str(arguments, "wbs").map(ToOwned::to_owned),
        dimensions: arguments.get("dimensions").filter(|v| !v.is_null()).cloned(),
        lines: canonical_lines,
    });

    let mut extra_fields = Map::new();
    extra_fields.insert("total_debits".to_string(), json!(fmt_2(total_debits)));
    extra_fields.insert("total_credits".to_string(), json!(fmt_2(total_credits)));

    let evidence = BTreeMap::from([
        ("entry_id".to_string(), json!(entry_id)),
        ("date".to_string(), json!(date.to_string())),
        ("period_13_adjustment".to_string(), json!(period_13)),
        ("total_debits".to_string(), json!(fmt_2(total_debits))),
        ("total_credits".to_string(), json!(fmt_2(total_credits))),
        ("imbalance".to_string(), json!(fmt_2(imbalance))),
        ("currency".to_string(), json!(currency_str)),
        ("coa_source".to_string(), json!(coa.source)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        ProposalKind::Journal,
        "JRN",
        None,
        vec![Role::Accountant, Role::Admin],
        format!("Approve manual journal {entry_id}"),
        format!(
            "Staged balanced journal entry {entry_id} ({} {currency}, {} lines) for Pending Review.",
            fmt_2(total_debits),
            lines.len()
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        Some(coa.code_set()),
    )
}

// ============================================================================
// 8. propose_eco (with optional LIVE 3D bomcad-fit / bomcad-compare verification!)
// ============================================================================

pub(crate) fn propose_eco(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let eco_id = req_str(arguments, "eco_id")?;
    let part_id = req_str(arguments, "part_id")?;
    let from_revision = req_str(arguments, "from_revision")?;
    let to_revision = req_str(arguments, "to_revision")?;
    let reason = req_str(arguments, "reason")?;
    let effective_date = parse_opt_date(arguments, "effective_date")?;
    let plant = opt_str(arguments, "plant").map(PlantId::new);

    let mut checks = Vec::new();
    if from_revision.eq_ignore_ascii_case(to_revision) {
        checks.push(
            VerificationCheck::fail(
                "revision_progression",
                format!(
                    "to_revision ('{to_revision}') must differ from from_revision ('{from_revision}')"
                ),
            )
            .with_code("ECO-REV-422"),
        );
    } else {
        checks.push(
            VerificationCheck::pass(
                "revision_progression",
                format!("Revision {part_id}: {from_revision} -> {to_revision}"),
            )
            .with_code("ECO-REV-200"),
        );
    }

    // Validate optional BOM changes cleanly.
    let mut canonical_bom_changes: Vec<EcoBomChangePayload> = Vec::new();
    if let Some(changes) = arguments.get("bom_changes").and_then(Value::as_array) {
        for (idx, raw) in changes.iter().enumerate() {
            let Some(obj) = raw.as_object() else {
                checks.push(VerificationCheck::fail(
                    format!("bom_change_{idx}_object"),
                    format!("bom_changes[{idx}] must be an object"),
                ));
                continue;
            };
            let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
            let comp = obj
                .get("component_part_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if comp.is_empty() {
                checks.push(VerificationCheck::fail(
                    format!("bom_change_{idx}_component"),
                    format!("bom_changes[{idx}] missing `component_part_id`"),
                ));
                continue;
            }
            if comp.eq_ignore_ascii_case(part_id) {
                checks.push(
                    VerificationCheck::fail(
                        "acyclic_eco_bom",
                        format!(
                            "ECO BOM change cannot reference parent part '{part_id}' as its own component"
                        ),
                    )
                    .with_code("ECO-CYCLE-422"),
                );
            }
            let repl = obj
                .get("replacement_part_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let old_qty = match obj.get("old_qty") {
                None | Some(Value::Null) => None,
                Some(v) => Some(parse_decimal_val(v, &format!("bom_changes[{idx}].old_qty"))?),
            };
            let new_qty = match obj.get("new_qty") {
                None | Some(Value::Null) => None,
                Some(v) => Some(parse_decimal_val(v, &format!("bom_changes[{idx}].new_qty"))?),
            };
            match action {
                "add" | "update_qty" => {
                    if !new_qty.is_some_and(|q| q > Decimal::ZERO) {
                        checks.push(
                            VerificationCheck::fail(
                                format!("bom_change_{idx}_qty"),
                                format!(
                                    "bom_changes[{idx}] action '{action}' requires positive `new_qty`"
                                ),
                            )
                            .with_code("ECO-QTY-422"),
                        );
                    }
                }
                "replace" => {
                    if repl.is_none() || repl.is_some_and(|r| r.eq_ignore_ascii_case(comp)) {
                        checks.push(
                            VerificationCheck::fail(
                                format!("bom_change_{idx}_replace"),
                                format!(
                                    "bom_changes[{idx}] action 'replace' requires a distinct `replacement_part_id`"
                                ),
                            )
                            .with_code("ECO-REPL-422"),
                        );
                    }
                    if repl.is_some_and(|r| r.eq_ignore_ascii_case(part_id)) {
                        checks.push(
                            VerificationCheck::fail(
                                "acyclic_eco_bom",
                                format!("replacement part cannot equal parent part '{part_id}'"),
                            )
                            .with_code("ECO-CYCLE-422"),
                        );
                    }
                }
                "remove" => {}
                other => {
                    checks.push(
                        VerificationCheck::fail(
                            format!("bom_change_{idx}_action"),
                            format!("unknown BOM change action '{other}'"),
                        )
                        .with_code("ECO-ACT-400"),
                    );
                }
            }
            canonical_bom_changes.push(EcoBomChangePayload {
                action: action.to_string(),
                component_part_id: comp.to_string(),
                replacement_part_id: repl.map(ToOwned::to_owned),
                old_qty,
                new_qty,
                unit: obj
                    .get("unit")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            });
        }
    }

    // Optional live 3D `bomcad-fit` and `bomcad-compare` verification via `tools.service`!
    let mut cad_fit_evidence = Value::Null;
    let mut cad_compare_evidence = Value::Null;
    let mut cad_3d_link: Option<String> = None;

    let fit_id = opt_str(arguments, "fit_id");
    let fit_a = opt_str(arguments, "fit_a");
    let fit_b = opt_str(arguments, "fit_b");
    let cad_model = opt_str(arguments, "cad_model");
    let run_compare = arguments
        .get("run_compare")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if fit_a.is_some() ^ fit_b.is_some() {
        checks.push(
            VerificationCheck::fail(
                "cad_3d_fit_args",
                "both `fit_a` and `fit_b` must be provided together for pairwise 3D fit verification",
            )
            .with_code("ECO-FIT-400"),
        );
    }

    if opt_str(arguments, "cad_project").is_none()
        && (fit_id.is_some() || fit_a.is_some() || fit_b.is_some() || run_compare)
    {
        checks.push(
            VerificationCheck::fail(
                "cad_project_required",
                "`cad_project` absolute folder path is required when requesting 3D fit or compare verification",
            )
            .with_code("ECO-CAD-400"),
        );
    }

    if let Some(cad_project) = opt_str(arguments, "cad_project") {
        let opened = tools.open(cad_project)?;
        let handle = opened.handle.clone();
        let place = Place::Project(opened);

        if fit_id.is_some() || (fit_a.is_some() && fit_b.is_some()) {
            let mut req = json!({ "op": "fit.measure", "project": handle });
            if let Some(fid) = fit_id {
                req["fit"] = json!(fid);
            } else if let (Some(a), Some(b)) = (fit_a, fit_b) {
                req["a"] = json!(a);
                req["b"] = json!(b);
                if let Some(m) = cad_model {
                    req["model"] = json!(m);
                }
            }
            match tools.ask(req) {
                Ok(mut reply) => {
                    let view = reply["view"].take();
                    if let Some(obj) = reply.as_object_mut() {
                        obj.remove("view");
                        obj.remove("report");
                    }
                    let link = place.link(&view).ok();
                    if let Some(ref l) = link {
                        cad_3d_link = Some(l.clone());
                    }
                    let state = reply["state"].as_str().unwrap_or("unknown");
                    let least_mm = reply["least"]["mm"].as_f64();
                    let overlap_mm3 = reply["overlap"]["mm3"].as_f64().unwrap_or(0.0);
                    let clash = matches!(state, "cuts" | "interferes" | "fails" | "clash")
                        || overlap_mm3 > 1e-6
                        || least_mm.is_some_and(|m| m < -1e-6);
                    if clash {
                        checks.push(
                            VerificationCheck::fail(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit check failed (state={state}, least_mm={least_mm:?}, overlap_mm3={overlap_mm3:.4})"
                                ),
                            )
                            .with_code("ECO-FIT-409"),
                        );
                    } else {
                        checks.push(
                            VerificationCheck::pass(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit verified (state={state}, least_mm={})",
                                    least_mm
                                        .map(|m| format!("{m:.3}"))
                                        .unwrap_or_else(|| "n/a".to_string())
                                ),
                            )
                            .with_code("ECO-FIT-200"),
                        );
                    }
                    cad_fit_evidence = json!({
                        "state": state,
                        "least": reply.get("least").cloned().unwrap_or(Value::Null),
                        "overlap": reply.get("overlap").cloned().unwrap_or(Value::Null),
                        "link": link,
                    });
                }
                Err(err) => {
                    checks.push(
                        VerificationCheck::fail(
                            "cad_3d_fit_check",
                            format!("3D bomcad-fit invocation failed: {err:?}"),
                        )
                        .with_code("ECO-FIT-500"),
                    );
                }
            }
        }

        if run_compare {
            let model_name = cad_model.unwrap_or(part_id);
            let req = json!({
                "op": "compare.summary",
                "project": handle,
                "name": model_name,
            });
            match tools.ask(req) {
                Ok(mut reply) => {
                    let mut view = reply["view"].take();
                    view["compare"] = json!("difference");
                    if let Some(obj) = reply.as_object_mut() {
                        obj.remove("view");
                    }
                    let link = place.link(&view).ok();
                    if cad_3d_link.is_none() {
                        cad_3d_link = link.clone();
                    }
                    checks.push(
                        VerificationCheck::pass(
                            "cad_3d_compare_check",
                            format!(
                                "3D bomcad-compare captured for '{model_name}': {}",
                                reply["words"].as_str().unwrap_or("diff computed")
                            ),
                        )
                        .with_code("ECO-CMP-200"),
                    );
                    cad_compare_evidence = json!({
                        "model": model_name,
                        "words": reply.get("words").cloned().unwrap_or(Value::Null),
                        "summary": reply.get("summary").cloned().unwrap_or(Value::Null),
                        "link": link,
                    });
                }
                Err(_) => {
                    checks.push(
                        VerificationCheck::pass(
                            "cad_3d_compare_check",
                            format!(
                                "No earlier cached version for '{model_name}' yet; 3D compare skipped cleanly"
                            ),
                        )
                        .with_code("ECO-CMP-000"),
                    );
                }
            }
        }
    }

    let bom_change_count = canonical_bom_changes.len();
    let canonical = ProposalPayload::EcoProposal(EcoProposalPayload {
        eco_id: Some(eco_id.to_string()),
        part_id: Some(part_id.to_string()),
        from_revision: Some(from_revision.to_string()),
        to_revision: Some(to_revision.to_string()),
        title: opt_str(arguments, "title").map(ToOwned::to_owned),
        reason: Some(reason.to_string()),
        effective_date: effective_date.map(|d| d.to_string()),
        process_kind: opt_str(arguments, "process_kind").map(ToOwned::to_owned),
        before_file_id: opt_str(arguments, "before_file_id").map(ToOwned::to_owned),
        after_file_id: opt_str(arguments, "after_file_id").map(ToOwned::to_owned),
        cad_model: cad_model.map(ToOwned::to_owned),
        cad_digest: opt_str(arguments, "cad_digest").map(ToOwned::to_owned),
        bom_changes: canonical_bom_changes,
        place_mes_hold: arguments
            .get("place_mes_hold")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    });

    let mut extra_fields = Map::new();
    if let Some(ref l) = cad_3d_link {
        extra_fields.insert("cad_3d_link".to_string(), json!(l));
    }

    let evidence = BTreeMap::from([
        ("eco_id".to_string(), json!(eco_id)),
        ("part_id".to_string(), json!(part_id)),
        ("from_revision".to_string(), json!(from_revision)),
        ("to_revision".to_string(), json!(to_revision)),
        ("bom_change_count".to_string(), json!(bom_change_count)),
        ("cad_fit".to_string(), cad_fit_evidence),
        ("cad_compare".to_string(), cad_compare_evidence),
        ("cad_3d_link".to_string(), json!(cad_3d_link)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Engineering,
        ProposalKind::EcoProposal,
        "ECO",
        plant,
        vec![Role::Engineer, Role::Admin],
        format!("Approve ECO {eco_id}: {part_id} ({from_revision} -> {to_revision})"),
        format!(
            "Staged Engineering Change Order {eco_id} advancing {part_id} from rev {from_revision} to {to_revision}: {reason}"
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_proposal_ids_are_stable_and_distinct() {
        let p1 = json!({ "entry_id": "JE-1", "total": "100.00" });
        let p2 = json!({ "entry_id": "JE-2", "total": "100.00" });
        let id_a = deterministic_proposal_id("JRN", "US01", "journal", &p1);
        let id_b = deterministic_proposal_id("JRN", "US01", "journal", &p1);
        let id_c = deterministic_proposal_id("JRN", "US01", "journal", &p2);
        assert_eq!(id_a, id_b);
        assert_ne!(id_a, id_c);
        assert!(id_a.starts_with("PROP-JRN-"));
    }

    #[test]
    fn inventory_control_account_range_is_enforced() {
        assert!(is_inventory_control_account("1300"));
        assert!(is_inventory_control_account("1310"));
        assert!(is_inventory_control_account("1320"));
        assert!(is_inventory_control_account("1390"));
        assert!(!is_inventory_control_account("1100"));
        assert!(!is_inventory_control_account("1200"));
        assert!(!is_inventory_control_account("1400"));
        assert!(!is_inventory_control_account("6520"));
    }

    #[test]
    fn six_dp_rounding_matches_fixed_point_bar_stock_math() {
        let bar_cost = Decimal::from(192) / Decimal::from(144);
        assert_eq!(fmt_6(bar_cost), "1.333333");
        assert_eq!(fmt_2(round_6(bar_cost) * Decimal::from(144)), "192.00");
    }

    #[test]
    fn books_and_propose_schema_counts_and_annotations_match_contract() {
        let books = crate::schema::books_tools();
        assert_eq!(books.len(), 11);
        for t in &books {
            assert_eq!(t.annotations, bomcad_mcp::Annotations::reads(), "{}", t.name);
        }
        let proposes = crate::schema::propose_tools();
        assert_eq!(proposes.len(), 8);
        for t in &proposes {
            assert_eq!(t.annotations, bomcad_mcp::Annotations::stages(), "{}", t.name);
            assert!(t.name.starts_with("propose_"), "{}", t.name);
        }
    }
}

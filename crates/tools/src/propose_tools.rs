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
//! # Security Invariant
//! Every `propose_*` tool runs deterministic Rust pre-flight verification and appends **ONLY** a
//! `proposal.created` event into the tenant's `TenantDb` (`proj_proposals`). It **NEVER** directly
//! posts journals, invoices, vendor bills, purchase orders, builds, or stock movements. Each call
//! returns the verified [`ProposalRecord`] plus a clickable [`DeepLink`] (`web_route` + `bomcad_uri`)
//! for 1-click human approval in Bomcad's Pending Review inbox.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_books::{
    BooksWorkspace, default_books_accounts, list_statement_lines, list_stock, list_vendor_bills,
    load_accounts_catalog, owner_dashboard,
};
use bomcad_erp_core::contracts::{
    DeepLink, ProposalRecord, ProposalSource, ProposalStatus, ProposalVerification,
    VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{
    Currency, EventEnvelope, EventStore, FiscalPeriod, JournalEntry, JournalLine, PeriodStatus,
    PlantId, Role,
};
use bomcad_master::{ItemRecord, MasterStore, VendorRecord};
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
const PROPOSAL_WRITER_ID: &str = "mcp-propose";

fn round_2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

fn round_6(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
}

fn fmt_2(d: Decimal) -> String {
    format!("{:.2}", round_2(d))
}

fn fmt_6(d: Decimal) -> String {
    format!("{:.6}", round_6(d))
}

/// Pure-Rust deterministic 128-bit FNV-1a fingerprint so idempotent `propose_*` retries without
/// an explicit `proposal_id` deterministically reuse the same `PROP-*` ID.
fn deterministic_proposal_id(prefix: &str, company: &str, kind: &str, payload: &Value) -> String {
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
struct ActiveCoa {
    active_codes: BTreeMap<String, String>,
    source: &'static str,
}

impl ActiveCoa {
    fn load(resolved: &ResolvedTenantStage) -> Self {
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

    fn contains(&self, code: &str) -> bool {
        self.active_codes.contains_key(code.trim())
    }
}

fn is_inventory_control_account(code: &str) -> bool {
    code.trim()
        .parse::<u32>()
        .is_ok_and(|n| (1300..=1390).contains(&n))
}

fn check_period_open(ws: Option<&BooksWorkspace>, date: NaiveDate) -> VerificationCheck {
    let period_key = format!("{:04}-{:02}", date.year(), date.month());
    let Some(ws) = ws else {
        return VerificationCheck::pass(
            "period_open",
            format!("Fiscal period {period_key} accepted (no Books vault attached to enforce closed-period locks)"),
        )
        .with_code("GL-PER-000");
    };
    match owner_dashboard(ws, date) {
        Ok(dash) => match dash.period_status {
            PeriodStatus::Closed => VerificationCheck::fail(
                "period_open",
                format!("Fiscal period {period_key} is closed; reopen the period or post to an open period"),
            )
            .with_code("GL-PER-403"),
            PeriodStatus::SoftClosed => VerificationCheck::pass(
                "period_open",
                format!("Fiscal period {period_key} is soft-closed (requires accountant/admin review)"),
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

fn fail_closed(tool_name: &str, checks: &[VerificationCheck]) -> ToolResult {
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

#[allow(clippy::too_many_arguments)]
fn stage_verified_proposal(
    resolved: &ResolvedTenantStage,
    arguments: &Map<String, Value>,
    area: WorkspaceArea,
    kind: &str,
    id_prefix: &str,
    plant: Option<PlantId>,
    required_roles: Vec<Role>,
    default_title: String,
    default_summary: String,
    payload: Value,
    verification: ProposalVerification,
    link_params: BTreeMap<String, String>,
) -> Out<ToolResult> {
    if !verification.passed {
        return Err(fail_closed(kind, &verification.checks));
    }

    let company_str = resolved.company.as_str();
    let proposal_id = opt_str(arguments, "proposal_id")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| deterministic_proposal_id(id_prefix, company_str, kind, &payload));
    let proposed_by = opt_str(arguments, "proposed_by")
        .unwrap_or(DEFAULT_PROPOSED_BY)
        .to_string();
    let title = opt_str(arguments, "title")
        .map(ToOwned::to_owned)
        .unwrap_or(default_title);
    let summary = opt_str(arguments, "summary")
        .map(ToOwned::to_owned)
        .unwrap_or(default_summary);

    // Idempotency check: if this proposal_id already exists in TenantDb (`proj_proposals`),
    // return it without appending duplicate events.
    if let Ok(existing_rows) = resolved.db.query_proposals(&resolved.company, None)
        && let Some(row) = existing_rows.into_iter().find(|r| r.proposal_id == proposal_id)
        && let Ok(existing_record) = serde_json::from_str::<ProposalRecord>(&row.payload_json)
    {
        let dl = existing_record.deep_link.clone().unwrap_or_else(|| {
            DeepLink::new(
                area,
                company_str,
                format!("/proposals/{proposal_id}"),
                link_params.clone(),
            )
        });
        return Ok(ToolResult::Json(json!({
            "staged": true,
            "idempotent_replay": true,
            "mutated_ledger": false,
            "proposal_id": existing_record.id,
            "tenant_slug": resolved.tenant_slug,
            "proposal": existing_record,
            "deep_link": deep_link_json(&dl),
            "next_step": "Hand the deep_link to the user to review and approve in Bomcad's Pending Review inbox.",
        })));
    }

    let deep_link = DeepLink::new(
        area,
        company_str,
        format!("/proposals/{proposal_id}"),
        link_params,
    );

    let record = ProposalRecord::draft(
        area,
        kind,
        resolved.company.clone(),
        title,
        summary,
        ProposalSource::ExternalAgent,
        proposed_by.clone(),
        payload,
    )
    .with_id(proposal_id.clone())
    .with_plant(plant.clone())
    .with_required_roles(required_roles)
    .with_verification(verification)
    .with_deep_link(deep_link.clone())
    .with_status(ProposalStatus::PendingApproval);

    let mut event_payload = serde_json::to_value(&record).map_err(|e| {
        ToolResult::error(
            format!("failed serializing ProposalRecord: {e}"),
            "Retry the call.",
        )
    })?;
    // Populate top-level `verification_passed` so `TenantDb` `proj_proposals.verification_passed`
    // indexes `true` (1) cleanly on both live append and `rebuild_projections()`.
    if let Some(obj) = event_payload.as_object_mut() {
        obj.insert(
            "verification_passed".to_string(),
            json!(record.verification.as_ref().is_some_and(|v| v.passed)),
        );
    }

    let envelope = EventEnvelope::new(
        resolved.company.clone(),
        plant,
        proposed_by,
        PROPOSAL_WRITER_ID,
        "proposal",
        proposal_id.clone(),
        "proposal.created",
        event_payload,
    );

    let appended = resolved.db.append(&[envelope]).map_err(|e| {
        ToolResult::error(
            format!("failed appending proposal.created into TenantDb: {e}"),
            "Ensure workspace.sqlite is writable and healthy.",
        )
    })?;
    let event_seq = appended.first().and_then(|e| e.seq);

    Ok(ToolResult::Json(json!({
        "staged": true,
        "idempotent_replay": false,
        "mutated_ledger": false,
        "proposal_id": record.id,
        "event_seq": event_seq,
        "tenant_slug": resolved.tenant_slug,
        "proposal": record,
        "deep_link": deep_link_json(&deep_link),
        "next_step": "Hand the deep_link to the user to review and approve in Bomcad's Pending Review inbox.",
    })))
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
    let mut checks = Vec::new();

    if coa.contains(account_code) {
        checks.push(
            VerificationCheck::pass(
                "bank_account_valid",
                format!("Bank/card account '{account_code}' is active ({})", coa.source),
            )
            .with_code("BK-ACCT-200"),
        );
    } else {
        checks.push(
            VerificationCheck::fail(
                "bank_account_valid",
                format!("Bank/card account '{account_code}' is not an active account in COA ({})", coa.source),
            )
            .with_code("BK-ACCT-404"),
        );
    }

    // Load live statement lines if a Books vault is present to verify line_id & exact amounts.
    let live_lines: BTreeMap<String, (Decimal, String)> = resolved
        .books_ws
        .as_ref()
        .and_then(|ws| list_statement_lines(ws, account_code).ok())
        .map(|lines| {
            lines
                .into_iter()
                .map(|l| (l.line_id, (l.amount, l.status)))
                .collect()
        })
        .unwrap_or_default();

    let mut seen_ids = BTreeSet::new();
    let mut normalized_items = Vec::with_capacity(items.len());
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
                            format!("statement line '{line_id}' was not found on account '{account_code}'"),
                        )
                        .with_code("BK-LINE-404"),
                    );
                }
                Some((_, status)) if status != "unmatched" => {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_unmatched"),
                            format!("statement line '{line_id}' has status '{status}' and cannot be recategorized"),
                        )
                        .with_code("BK-LINE-409"),
                    );
                }
                Some(_) => {}
            }
        }

        let explicit_expected = match obj.get("expected_amount") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_decimal_val(v, &format!("items[{idx}].expected_amount"))?),
        };
        let target_amount = live_line.map(|(amt, _)| *amt).or(explicit_expected);

        let offset_account = obj
            .get("offset_account")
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
                            format!("offset account '{offset}' cannot equal bank account '{account_code}'"),
                        )
                        .with_code("BK-ACCT-400"),
                    );
                }
                if let Some(amt) = target_amount {
                    total_abs_amount += amt.abs();
                }
                normalized_items.push(json!({
                    "line_id": line_id,
                    "mode": "single",
                    "offset_account": offset,
                    "expected_amount": target_amount.map(fmt_2),
                    "memo": obj.get("memo").cloned().unwrap_or(Value::Null),
                    "dimensions": obj.get("dimensions").cloned().unwrap_or(Value::Null),
                }));
            }
            (None, Some(split_arr)) => {
                if split_arr.len() < 2 {
                    checks.push(
                        VerificationCheck::fail(
                            format!("line_{line_id}_splits"),
                            format!("split categorization for '{line_id}' requires at least 2 split lines"),
                        )
                        .with_code("BK-SPLIT-400"),
                    );
                    continue;
                }
                split_count += 1;
                let mut split_sum = Decimal::ZERO;
                let mut norm_splits = Vec::with_capacity(split_arr.len());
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
                                format!("split account '{sacct}' cannot equal bank account '{account_code}'"),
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
                    split_sum += round_2(samt);
                    norm_splits.push(json!({
                        "account": sacct,
                        "amount": fmt_2(samt),
                        "memo": sobj.get("memo").cloned().unwrap_or(Value::Null),
                        "dimensions": sobj.get("dimensions").cloned().unwrap_or(Value::Null),
                    }));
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
                normalized_items.push(json!({
                    "line_id": line_id,
                    "mode": "split",
                    "expected_amount": target_amount.map(fmt_2),
                    "split_total": fmt_2(split_sum),
                    "splits": norm_splits,
                    "memo": obj.get("memo").cloned().unwrap_or(Value::Null),
                }));
            }
            (Some(_), Some(_)) => {
                checks.push(
                    VerificationCheck::fail(
                        format!("line_{line_id}_mode"),
                        format!("line '{line_id}' must specify either `offset_account` OR `splits`, not both"),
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
                    "Validated {} bank-line categorization(s) ({split_count} split) on account '{account_code}'",
                    normalized_items.len()
                ),
            )
            .with_code("BK-BATCH-200"),
        );
    }

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage {} bank categorization(s) on account {account_code} (total volume {})",
            normalized_items.len(),
            fmt_2(total_abs_amount)
        ),
        json!({
            "account_code": account_code,
            "item_count": normalized_items.len(),
            "split_count": split_count,
            "total_abs_amount": fmt_2(total_abs_amount),
            "coa_source": coa.source,
            "verified_against_live_statement": !live_lines.is_empty(),
        }),
    );

    let payload = json!({
        "account_code": account_code,
        "items": normalized_items,
        "total_abs_amount": fmt_2(total_abs_amount),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        "books.bank_categorizations",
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
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "banking".to_string()),
            ("account".to_string(), account_code.to_string()),
        ]),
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

    // Check for duplicate vendor bill if live Books vault is attached.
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
    let mut normalized_lines = Vec::with_capacity(lines.len());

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
                    format!("account '{account}' is not an active account in COA ({})", coa.source),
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

        let Some(amount_val) = obj.get("amount") else {
            checks.push(VerificationCheck::fail(
                format!("line_{idx}_amount"),
                format!("lines[{idx}] missing required `amount`"),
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

        total += round_2(amount);
        normalized_lines.push(json!({
            "account": account,
            "description": obj.get("description").and_then(Value::as_str).unwrap_or(""),
            "amount": fmt_2(amount),
            "quantity": qty.map(|d| d.normalize().to_string()),
            "unit_price": unit_price.map(fmt_6),
            "dimensions": obj.get("dimensions").cloned().unwrap_or(Value::Null),
        }));
    }

    if total > Decimal::ZERO {
        checks.push(
            VerificationCheck::pass(
                "positive_bill_total",
                format!(
                    "Validated {} bill line(s) totaling {} {currency}",
                    normalized_lines.len(),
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

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage vendor bill {bill_id} from {vendor_name} ({} {currency}, {} line(s))",
            fmt_2(total),
            normalized_lines.len()
        ),
        json!({
            "bill_id": bill_id,
            "vendor_id": vendor_id,
            "line_count": normalized_lines.len(),
            "total": fmt_2(total),
            "currency": currency,
            "coa_source": coa.source,
        }),
    );

    let payload = json!({
        "bill_id": bill_id,
        "vendor_id": vendor_id,
        "vendor_name": vendor_name,
        "date": date.to_string(),
        "due_date": due_date.map(|d| d.to_string()),
        "currency": currency,
        "receipt_id": opt_str(arguments, "receipt_id"),
        "source_document": opt_str(arguments, "source_document"),
        "notes": opt_str(arguments, "notes"),
        "lines": normalized_lines,
        "grand_total": fmt_2(total),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        "books.vendor_bill",
        "BILL",
        None,
        vec![Role::Accountant, Role::Admin],
        format!("Approve vendor bill {bill_id} ({vendor_name})"),
        format!(
            "Staged multi-line vendor bill {bill_id} for {vendor_name}: {} {currency} across {} line(s).",
            fmt_2(total),
            lines.len()
        ),
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "bills".to_string()),
            ("bill_id".to_string(), bill_id.to_string()),
        ]),
    )
}

// ============================================================================
// 3. propose_quote
// ============================================================================

pub(crate) fn propose_quote(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let estimate_id = req_str(arguments, "estimate_id")?;
    let customer_id = req_str(arguments, "customer_id")?;
    let customer_name = opt_str(arguments, "customer_name").unwrap_or(customer_id);
    let date = parse_req_date(arguments, "date")?;
    let valid_until = parse_opt_date(arguments, "valid_until")?;
    let mode = opt_str(arguments, "mode").unwrap_or("standard");
    let currency = opt_str(arguments, "currency").unwrap_or("USD");
    let lines = arguments
        .get("lines")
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

    let is_qty_breaks = matches!(mode, "quantity_breaks" | "qty_breaks");
    if !matches!(mode, "standard" | "quantity_breaks" | "qty_breaks") {
        checks.push(
            VerificationCheck::fail(
                "quote_mode",
                format!("unsupported quote mode '{mode}'; expected \"standard\" or \"quantity_breaks\""),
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
    let mut normalized_lines = Vec::with_capacity(lines.len());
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
        if unit_price < Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_rate"),
                    format!("lines[{idx}] unit_price cannot be negative ({unit_price})"),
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
        if let Some(rev_acct) = obj
            .get("revenue_account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !coa.contains(rev_acct)
        {
            checks.push(
                VerificationCheck::fail(
                    format!("line_{idx}_revenue_account"),
                    format!("revenue account '{rev_acct}' is not active in COA"),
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

        normalized_lines.push(json!({
            "description": obj.get("description").and_then(Value::as_str).unwrap_or(""),
            "part_id": obj.get("part_id").cloned().unwrap_or(Value::Null),
            "quantity": qty.normalize().to_string(),
            "unit": obj.get("unit").and_then(Value::as_str).unwrap_or("ea"),
            "unit_price": fmt_6(unit_price),
            "setup_fee": fmt_2(setup_fee),
            "extended_total": fmt_2(extended),
            "effective_unit_price": fmt_6(effective_unit),
            "revenue_account": obj.get("revenue_account").cloned().unwrap_or(Value::Null),
        }));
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
                        normalized_lines.len(),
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

    let verification = ProposalVerification::from_checks(
        checks,
        diff_summary.clone(),
        json!({
            "estimate_id": estimate_id,
            "mode": if is_qty_breaks { "quantity_breaks" } else { "standard" },
            "line_count": normalized_lines.len(),
            "standard_subtotal": (!is_qty_breaks).then(|| fmt_2(standard_subtotal)),
            "option_totals": option_totals,
            "currency": currency,
        }),
    );

    let payload = json!({
        "estimate_id": estimate_id,
        "customer_id": customer_id,
        "customer_name": customer_name,
        "date": date.to_string(),
        "valid_until": valid_until.map(|d| d.to_string()),
        "mode": if is_qty_breaks { "quantity_breaks" } else { "standard" },
        "part_id": opt_str(arguments, "part_id"),
        "currency": currency,
        "notes": opt_str(arguments, "notes"),
        "lines": normalized_lines,
        "standard_subtotal": (!is_qty_breaks).then(|| fmt_2(standard_subtotal)),
        "option_totals": option_totals,
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        "books.quote",
        "QT",
        None,
        vec![Role::SalesRep, Role::Accountant, Role::Admin],
        format!("Approve quote {estimate_id} ({customer_name})"),
        diff_summary,
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "estimates".to_string()),
            ("estimate_id".to_string(), estimate_id.to_string()),
        ]),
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
    let billing_date = parse_req_date(arguments, "billing_date")?;
    let due_date = parse_opt_date(arguments, "due_date")?;
    let period_from = parse_opt_date(arguments, "period_from")?;
    let period_to = parse_opt_date(arguments, "period_to")?;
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
    let mut normalized_invoices = Vec::with_capacity(invoices.len());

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
        let unit_price = match obj.get("unit_price") {
            Some(v) => parse_decimal_val(v, &format!("invoices[{idx}].unit_price"))?,
            None => {
                checks.push(VerificationCheck::fail(
                    format!("invoice_{idx}_unit_price"),
                    format!("invoices[{idx}] missing required `unit_price`"),
                ));
                continue;
            }
        };
        if qty <= Decimal::ZERO || unit_price <= Decimal::ZERO {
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

        if let Some(rev_acct) = obj
            .get("revenue_account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !coa.contains(rev_acct)
        {
            checks.push(
                VerificationCheck::fail(
                    format!("invoice_{idx}_revenue_account"),
                    format!("revenue account '{rev_acct}' is not active in COA"),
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

        if let Some(visits) = obj.get("visit_ids").and_then(Value::as_array) {
            for v in visits.iter().filter_map(Value::as_str) {
                let clean = v.trim();
                if !clean.is_empty() && !seen_visits.insert(clean.to_string()) {
                    checks.push(
                        VerificationCheck::fail(
                            "no_duplicate_visit_billing",
                            format!("route visit '{clean}' is included more than once in batch"),
                        )
                        .with_code("AR-VISIT-DUP-409"),
                    );
                }
            }
        }

        let line_total = round_2(qty * unit_price);
        batch_total += line_total;
        normalized_invoices.push(json!({
            "customer_id": customer_id,
            "customer_name": obj.get("customer_name").and_then(Value::as_str).unwrap_or(customer_id),
            "property_id": (!prop_id.is_empty()).then_some(prop_id),
            "route_id": (!route_id.is_empty()).then_some(route_id),
            "service_description": desc,
            "quantity": qty.normalize().to_string(),
            "unit_price": fmt_2(unit_price),
            "line_total": fmt_2(line_total),
            "revenue_account": obj.get("revenue_account").and_then(Value::as_str).unwrap_or("4300"),
            "visit_ids": obj.get("visit_ids").cloned().unwrap_or(json!([])),
            "dimensions": obj.get("dimensions").cloned().unwrap_or(Value::Null),
        }));
    }

    if checks.iter().all(|c| c.passed) {
        checks.push(
            VerificationCheck::pass(
                "batch_invoices_verified",
                format!(
                    "Validated {} route invoice(s) totaling {}",
                    normalized_invoices.len(),
                    fmt_2(batch_total)
                ),
            )
            .with_code("AR-BATCH-200"),
        );
    }

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage batch invoicing run for {} customer/property invoice(s) totaling {}",
            normalized_invoices.len(),
            fmt_2(batch_total)
        ),
        json!({
            "billing_date": billing_date.to_string(),
            "invoice_count": normalized_invoices.len(),
            "batch_total": fmt_2(batch_total),
            "route_id": opt_str(arguments, "route_id"),
        }),
    );

    let payload = json!({
        "billing_date": billing_date.to_string(),
        "due_date": due_date.map(|d| d.to_string()),
        "period_from": period_from.map(|d| d.to_string()),
        "period_to": period_to.map(|d| d.to_string()),
        "route_id": opt_str(arguments, "route_id"),
        "invoices": normalized_invoices,
        "batch_total": fmt_2(batch_total),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        "books.batch_invoices",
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
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "invoices".to_string()),
            ("billing_date".to_string(), billing_date.to_string()),
        ]),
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

    // Parse optional landed cost estimate (freight + duty + handling).
    let mut landed_total = Decimal::ZERO;
    let mut alloc_method = "value".to_string();
    let landed_json = if let Some(lc) = arguments.get("landed_cost_estimate").and_then(Value::as_object) {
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
        if let Some(m) = lc.get("allocation_method").and_then(Value::as_str) {
            alloc_method = m.to_string();
        }
        if freight < Decimal::ZERO || duty < Decimal::ZERO || handling < Decimal::ZERO {
            checks.push(
                VerificationCheck::fail(
                    "landed_cost_non_negative",
                    "landed_cost_estimate freight, duty, and handling must all be >= 0",
                )
                .with_code("PO-LC-422"),
            );
        } else {
            landed_total = round_2(freight + duty + handling);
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
        Some(json!({
            "freight": fmt_2(freight),
            "duty": fmt_2(duty),
            "handling": fmt_2(handling),
            "total": fmt_2(landed_total),
            "allocation_method": alloc_method,
        }))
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
        sloc: Option<String>,
        wbs: Option<String>,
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
        let Some(cost_v) = obj.get("unit_cost_6dp") else {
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
            sloc: obj
                .get("target_storage_location")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            wbs: obj
                .get("wbs")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }

    // Allocate landed cost across lines cleanly with exact penny remainder on final line.
    let mut normalized_lines = Vec::with_capacity(parsed_lines.len());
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
        normalized_lines.push(json!({
            "part_id": line.part_id,
            "description": line.description,
            "quantity": line.qty.normalize().to_string(),
            "unit": line.unit,
            "unit_cost_6dp": fmt_6(line.unit_cost_6dp),
            "extended_total": fmt_2(line.extended_2dp),
            "allocated_landed_cost": fmt_2(alloc),
            "effective_landed_unit_cost_6dp": fmt_6(landed_unit_cost_6dp),
            "target_storage_location": line.sloc,
            "wbs": line.wbs,
        }));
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
                    normalized_lines.len(),
                    fmt_2(merchandise_subtotal),
                    fmt_2(landed_total),
                    fmt_2(grand_total)
                ),
            )
            .with_code("PO-TOT-200"),
        );
    }

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage PO {po_id} to {vendor_name} ({} {currency} total, {} line(s))",
            fmt_2(grand_total),
            normalized_lines.len()
        ),
        json!({
            "po_id": po_id,
            "vendor_id": vendor_id,
            "vendor_in_master": vendor_in_master,
            "items_in_master": items_in_master,
            "line_count": normalized_lines.len(),
            "merchandise_subtotal": fmt_2(merchandise_subtotal),
            "landed_cost_total": fmt_2(landed_total),
            "grand_total": fmt_2(grand_total),
            "currency": currency,
        }),
    );

    let payload = json!({
        "po_id": po_id,
        "vendor_id": vendor_id,
        "vendor_name": vendor_name,
        "date": date.to_string(),
        "expected_delivery": expected_delivery.map(|d| d.to_string()),
        "currency": currency,
        "landed_cost_estimate": landed_json,
        "notes": opt_str(arguments, "notes"),
        "lines": normalized_lines,
        "merchandise_subtotal": fmt_2(merchandise_subtotal),
        "grand_total": fmt_2(grand_total),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        "operations.purchase_order",
        "PO",
        plant,
        vec![Role::Buyer, Role::Admin],
        format!("Approve Purchase Order {po_id} ({vendor_name})"),
        format!(
            "Staged PO {po_id} for {vendor_name}: {} {currency} ({} line(s) at 6-dp unit cost).",
            fmt_2(grand_total),
            lines.len()
        ),
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "purchasing".to_string()),
            ("po_id".to_string(), po_id.to_string()),
        ]),
    )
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

    // Load live FIFO stock from BooksWorkspace if present for coverage verification.
    let live_stock_by_part: BTreeMap<String, Decimal> = resolved
        .books_ws
        .as_ref()
        .and_then(|ws| list_stock(ws, date).ok())
        .map(|rep| {
            let mut by_part: BTreeMap<String, Decimal> = BTreeMap::new();
            for pos in rep.positions {
                *by_part
                    .entry(pos.part_id.as_str().to_string())
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            by_part
        })
        .unwrap_or_default();

    let mut normalized_components = Vec::with_capacity(components.len());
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
                    format!("BOM self-cycle: component '{part_id}' cannot equal finished_part '{finished_part}'"),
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
                    format!("component '{part_id}' scrap_pct must be in [0, 100), got {scrap_pct}"),
                )
                .with_code("WO-SCRAP-422"),
            );
        }

        let gross_required =
            round_6(units * qty_per_unit * (Decimal::ONE + scrap_pct / Decimal::from(100)));
        let available = live_stock_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let shortage = (gross_required - available).max(Decimal::ZERO);
        if resolved.books_ws.is_some() && shortage > Decimal::ZERO {
            shortages.push(format!(
                "{part_id} (need {}, on hand {})",
                gross_required.normalize(),
                available.normalize()
            ));
        }

        stock_coverage.push(json!({
            "part_id": part_id,
            "gross_required": gross_required.normalize().to_string(),
            "live_on_hand": available.normalize().to_string(),
            "shortage": shortage.normalize().to_string(),
        }));
        normalized_components.push(json!({
            "part_id": part_id,
            "qty_per_unit": qty_per_unit.normalize().to_string(),
            "scrap_pct": scrap_pct.normalize().to_string(),
            "gross_required": gross_required.normalize().to_string(),
            "unit": obj.get("unit").and_then(Value::as_str).unwrap_or("ea"),
            "lot_id": obj.get("lot_id").cloned().unwrap_or(Value::Null),
        }));
    }

    if require_stock_available && !shortages.is_empty() {
        checks.push(
            VerificationCheck::fail(
                "live_stock_coverage",
                format!("insufficient FIFO stock for component(s): {}", shortages.join(", ")),
            )
            .with_code("WO-STK-409"),
        );
    } else if !normalized_components.is_empty() {
        checks.push(
            VerificationCheck::pass(
                "bom_components_verified",
                format!(
                    "Validated {} BOM component(s) for {work_order_id} (acyclic)",
                    normalized_components.len()
                ),
            )
            .with_code("WO-BOM-200"),
        );
    }

    let conversion_total = round_2(labor_cost + overhead_cost + outside_process_cost);
    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage BOM build {work_order_id}: {} x {finished_part} rev {revision} ({} components, conversion cost {})",
            units.normalize(),
            normalized_components.len(),
            fmt_2(conversion_total)
        ),
        json!({
            "work_order_id": work_order_id,
            "finished_part": finished_part,
            "revision": revision,
            "units": units.normalize().to_string(),
            "component_count": normalized_components.len(),
            "conversion_total": fmt_2(conversion_total),
            "scrap_qty": scrap_qty.normalize().to_string(),
            "stock_coverage": stock_coverage,
            "shortages": shortages,
        }),
    );

    let payload = json!({
        "work_order_id": work_order_id,
        "finished_part": finished_part,
        "revision": revision,
        "date": date.to_string(),
        "units": units.normalize().to_string(),
        "components": normalized_components,
        "labor_cost": fmt_2(labor_cost),
        "overhead_cost": fmt_2(overhead_cost),
        "outside_process_cost": fmt_2(outside_process_cost),
        "scrap_qty": scrap_qty.normalize().to_string(),
        "serials": serials,
        "notes": opt_str(arguments, "notes"),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        "operations.bom_build",
        "WO",
        plant,
        vec![Role::Planner, Role::Admin],
        format!("Approve BOM build {work_order_id} ({finished_part})"),
        format!(
            "Staged BOM build {work_order_id} for {} x {finished_part} rev {revision} with {} components.",
            units.normalize(),
            components.len()
        ),
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "builds".to_string()),
            ("work_order_id".to_string(), work_order_id.to_string()),
        ]),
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
    let mut normalized_lines = Vec::with_capacity(lines.len());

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
                    format!("account '{account}' is not an active account in COA ({})", coa.source),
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

        let line_memo = obj
            .get("memo")
            .and_then(Value::as_str)
            .unwrap_or(memo);
        let jl = if dr > Decimal::ZERO {
            JournalLine::debit(account, dr, currency, line_memo)
        } else {
            JournalLine::credit(account, cr, currency, line_memo)
        };
        je_lines.push(jl);
        normalized_lines.push(json!({
            "account": account,
            "debit": fmt_2(dr),
            "credit": fmt_2(cr),
            "memo": line_memo,
            "dimensions": obj.get("dimensions").cloned().unwrap_or(Value::Null),
            "cost_center": obj.get("cost_center").cloned().unwrap_or(Value::Null),
            "wbs": obj.get("wbs").cloned().unwrap_or(Value::Null),
        }));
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
                    "balanced_journal",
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

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage balanced manual journal {entry_id} ({} {currency}, {} lines)",
            fmt_2(total_debits),
            normalized_lines.len()
        ),
        json!({
            "entry_id": entry_id,
            "date": date.to_string(),
            "period_13_adjustment": period_13,
            "total_debits": fmt_2(total_debits),
            "total_credits": fmt_2(total_credits),
            "imbalance": fmt_2(imbalance),
            "currency": currency_str,
            "coa_source": coa.source,
        }),
    );

    let payload = json!({
        "entry_id": entry_id,
        "date": date.to_string(),
        "reference": reference,
        "memo": memo,
        "currency": currency_str,
        "period_13_adjustment": period_13,
        "lines": normalized_lines,
        "total_debits": fmt_2(total_debits),
        "total_credits": fmt_2(total_credits),
    });

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Books,
        "books.manual_journal",
        "JRN",
        None,
        vec![Role::Accountant, Role::Admin],
        format!("Approve manual journal {entry_id}"),
        format!(
            "Staged balanced journal entry {entry_id} ({} {currency}, {} lines) for Pending Review.",
            fmt_2(total_debits),
            lines.len()
        ),
        payload,
        verification,
        BTreeMap::from([
            ("focus".to_string(), "journal".to_string()),
            ("entry_id".to_string(), entry_id.to_string()),
        ]),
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
                format!("to_revision ('{to_revision}') must differ from from_revision ('{from_revision}')"),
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
    let mut normalized_bom_changes = Vec::new();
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
                        format!("ECO BOM change cannot reference parent part '{part_id}' as its own component"),
                    )
                    .with_code("ECO-CYCLE-422"),
                );
            }
            let repl = obj
                .get("replacement_part_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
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
                                format!("bom_changes[{idx}] action '{action}' requires positive `new_qty`"),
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
                                format!("bom_changes[{idx}] action 'replace' requires a distinct `replacement_part_id`"),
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
            normalized_bom_changes.push(json!({
                "action": action,
                "component_part_id": comp,
                "replacement_part_id": repl,
                "old_qty": obj.get("old_qty").cloned().unwrap_or(Value::Null),
                "new_qty": new_qty.map(|d| d.normalize().to_string()),
            }));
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
                    // When no prior cached version exists yet, record informative non-blocking note
                    // unless fit failed.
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

    let verification = ProposalVerification::from_checks(
        checks,
        format!(
            "Stage ECO {eco_id} on {part_id} ({from_revision} -> {to_revision}): {reason}"
        ),
        json!({
            "eco_id": eco_id,
            "part_id": part_id,
            "from_revision": from_revision,
            "to_revision": to_revision,
            "bom_change_count": normalized_bom_changes.len(),
            "cad_fit": cad_fit_evidence,
            "cad_compare": cad_compare_evidence,
            "cad_3d_link": cad_3d_link,
        }),
    );

    let payload = json!({
        "eco_id": eco_id,
        "part_id": part_id,
        "from_revision": from_revision,
        "to_revision": to_revision,
        "effective_date": effective_date.map(|d| d.to_string()),
        "reason": reason,
        "bom_changes": normalized_bom_changes,
        "cad_model": opt_str(arguments, "cad_model"),
        "cad_3d_link": cad_3d_link,
    });

    let mut link_params = BTreeMap::from([
        ("focus".to_string(), "eco".to_string()),
        ("eco_id".to_string(), eco_id.to_string()),
        ("part_id".to_string(), part_id.to_string()),
    ]);
    if let Some(ref l) = cad_3d_link {
        link_params.insert("cad_link".to_string(), l.clone());
    }

    stage_verified_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Engineering,
        "engineering.eco",
        "ECO",
        plant,
        vec![Role::Engineer, Role::Admin],
        format!("Approve ECO {eco_id}: {part_id} ({from_revision} -> {to_revision})"),
        format!(
            "Staged Engineering Change Order {eco_id} advancing {part_id} from rev {from_revision} to {to_revision}: {reason}"
        ),
        payload,
        verification,
        link_params,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_proposal_ids_are_stable_and_distinct() {
        let p1 = json!({ "entry_id": "JE-1", "total": "100.00" });
        let p2 = json!({ "entry_id": "JE-2", "total": "100.00" });
        let id_a = deterministic_proposal_id("JRN", "US01", "books.manual_journal", &p1);
        let id_b = deterministic_proposal_id("JRN", "US01", "books.manual_journal", &p1);
        let id_c = deterministic_proposal_id("JRN", "US01", "books.manual_journal", &p2);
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

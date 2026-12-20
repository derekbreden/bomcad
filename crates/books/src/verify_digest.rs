//! Deterministic SHA-256 audit digest computation for workspace verification,
//! covering the event log, closed checkpoints, chart of accounts, catalog items
//! (prices, costs, valuation methods, and posting accounts), and attachments.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, ErpResult, EventEnvelope, EventFilter, EventId, EventStore, accounts,
};
use bomcad_ledger::{MovementType, StockEventPayload};
use bomcad_master::{ItemRecord, ListQuery, MasterStore};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};

use crate::accounts::{BooksAccount, build_finance_engine};
use crate::purchasing::list_vendor_bills;
use crate::verify::{StoredCheckpointRow, VerificationCheck, event_effective_date, fmt_money_grouped};
use crate::workspace::BooksWorkspace;

pub(crate) struct CatalogDigestItem {
    pub id: String,
    pub status: String,
    pub version: u64,
    pub item: ItemRecord,
}

pub(crate) struct DigestInput<'a> {
    pub company_code: &'a str,
    pub currency: &'a str,
    pub event_count: u64,
    pub latest_seq: u64,
    pub chain_head: &'a str,
    pub closed_periods: &'a [String],
    pub accounts: &'a BTreeMap<AccountCode, BooksAccount>,
    pub catalog_items: &'a [CatalogDigestItem],
    pub events: &'a [EventEnvelope],
    pub checkpoints: &'a [StoredCheckpointRow],
    pub checks: &'a [VerificationCheck],
    pub attachments: &'a [(String, String)],
}

pub(crate) fn load_catalog_items_for_digest(
    ws: &BooksWorkspace,
) -> ErpResult<Vec<CatalogDigestItem>> {
    ws.store().with_reader(|conn| {
        let has_entities: bool = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'master_entities' LIMIT 1",
                [],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if !has_entities {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        let mut offset = 0usize;
        const PAGE_SIZE: usize = 500;
        loop {
            let page = MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(ws.company().as_str().to_string()),
                    include_archived: true,
                    limit: Some(PAGE_SIZE),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            for stored in page.items {
                items.push(CatalogDigestItem {
                    id: stored.data.id.as_str().to_string(),
                    status: stored.status,
                    version: stored.version,
                    item: stored.data,
                });
            }
            offset += fetched;
            if fetched == 0 || (offset as u64) >= page.total {
                break;
            }
        }
        items.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(items)
    })
}

pub(crate) fn compute_audit_digest(input: &DigestInput<'_>) -> String {
    let mut hasher = Sha256::new();
    let feed = |h: &mut Sha256, label: &str, bytes: &[u8]| {
        h.update(label.as_bytes());
        h.update(b":");
        h.update((bytes.len() as u64).to_be_bytes());
        h.update(bytes);
        h.update(b"\n");
    };

    feed(&mut hasher, "company", input.company_code.as_bytes());
    feed(&mut hasher, "currency", input.currency.as_bytes());
    feed(&mut hasher, "event_count", &input.event_count.to_be_bytes());
    feed(&mut hasher, "latest_seq", &input.latest_seq.to_be_bytes());
    feed(&mut hasher, "chain_head", input.chain_head.as_bytes());
    for period in input.closed_periods {
        feed(&mut hasher, "closed_period", period.as_bytes());
    }
    for (code, acct) in input.accounts {
        feed(&mut hasher, "acct_code", code.as_str().as_bytes());
        feed(&mut hasher, "acct_name", acct.name.as_bytes());
        feed(
            &mut hasher,
            "acct_type",
            format!("{:?}", acct.account_type).as_bytes(),
        );
        feed(&mut hasher, "acct_role", format!("{:?}", acct.role).as_bytes());
        feed(&mut hasher, "acct_active", &[u8::from(acct.active)]);
        feed(
            &mut hasher,
            "acct_parent",
            acct.parent_code.as_ref().map_or("", AccountCode::as_str).as_bytes(),
        );
        feed(
            &mut hasher,
            "acct_tax_line",
            acct.tax_line_hint.as_deref().unwrap_or("").as_bytes(),
        );
    }
    for entry in input.catalog_items {
        let it = &entry.item;
        feed(&mut hasher, "item_id", entry.id.as_bytes());
        feed(&mut hasher, "item_status", entry.status.as_bytes());
        feed(&mut hasher, "item_version", &entry.version.to_be_bytes());
        feed(&mut hasher, "item_sku", it.sku.as_bytes());
        feed(&mut hasher, "item_name", it.name.as_bytes());
        feed(&mut hasher, "item_kind", format!("{:?}", it.kind).as_bytes());
        feed(
            &mut hasher,
            "item_std_cost",
            it.standard_unit_cost_6dp.normalize().to_string().as_bytes(),
        );
        feed(
            &mut hasher,
            "item_sell_price",
            it.default_sell_price.normalize().to_string().as_bytes(),
        );
        feed(
            &mut hasher,
            "item_rev_acct",
            it.revenue_account.as_ref().map_or("", AccountCode::as_str).as_bytes(),
        );
        feed(
            &mut hasher,
            "item_cogs_acct",
            it.cogs_account.as_ref().map_or("", AccountCode::as_str).as_bytes(),
        );
        feed(
            &mut hasher,
            "item_inv_acct",
            it.inventory_account.as_ref().map_or("", AccountCode::as_str).as_bytes(),
        );
    }
    for ev in input.events {
        let seq = ev.seq.unwrap_or(0);
        feed(&mut hasher, "ev_seq", &seq.to_be_bytes());
        feed(&mut hasher, "ev_id", ev.id.to_string().as_bytes());
        feed(&mut hasher, "ev_actor", ev.actor_id.as_bytes());
        feed(&mut hasher, "ev_writer", ev.writer_id.as_bytes());
        feed(
            &mut hasher,
            "ev_occurred_at",
            ev.occurred_at.to_rfc3339().as_bytes(),
        );
        feed(&mut hasher, "ev_type", ev.event_type.as_bytes());
        feed(&mut hasher, "ev_agg", ev.aggregate_id.as_bytes());
        if let Ok(payload_bytes) = serde_json::to_vec(&ev.payload) {
            feed(&mut hasher, "ev_payload", &payload_bytes);
        }
    }
    for cp in input.checkpoints {
        let key = format!("{:04}-{:02}", cp.period_year, cp.period_num);
        feed(&mut hasher, "cp_period", key.as_bytes());
        feed(&mut hasher, "cp_hash", cp.state_hash.as_bytes());
    }
    for check in input.checks {
        feed(&mut hasher, "check_id", check.id.as_bytes());
        feed(&mut hasher, "check_ok", &[u8::from(check.passed)]);
        feed(&mut hasher, "check_count", &(check.count as u64).to_be_bytes());
        feed(&mut hasher, "check_summary", check.summary.as_bytes());
        for issue in &check.issues {
            feed(&mut hasher, "check_issue", issue.as_bytes());
        }
    }
    for (att_id, att_sha) in input.attachments {
        feed(&mut hasher, "att_id", att_id.as_bytes());
        feed(&mut hasher, "att_sha256", att_sha.as_bytes());
    }

    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn check_grir_clearing(
    ws: &BooksWorkspace,
    cutoff: NaiveDate,
    currency: &str,
    issues: &mut Vec<String>,
) {
    let cent = Decimal::new(1, 2);
    let mut expected_grir_credit = Decimal::ZERO;
    let mut procure_po_ids: BTreeSet<String> = BTreeSet::new();
    let mut procure_gr_ids: BTreeSet<String> = BTreeSet::new();
    let mut procure_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut procure_clearing_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    let bills_report = list_vendor_bills(ws, cutoff).ok();
    match bomcad_procure::received_goods(ws.store(), ws.company()) {
        Ok(receipts) => {
            for rec in receipts.iter().filter(|r| r.receipt.receipt_date <= cutoff) {
                procure_po_ids.insert(rec.receipt.po_id.clone());
                procure_gr_ids.insert(rec.receipt.gr_id.clone());
                procure_je_ids.insert(rec.receipt.journal_entry_id.clone());
                *procure_clearing_by_date
                    .entry(rec.receipt.receipt_date)
                    .or_insert(Decimal::ZERO) += rec.clearing.round_dp(2);
                let mut billed_fn = Decimal::ZERO;
                if let Some(ref bills) = bills_report {
                    for bill in bills
                        .bills
                        .iter()
                        .filter(|b| b.receipt_id.as_deref() == Some(rec.receipt.gr_id.as_str()))
                    {
                        if let Ok(Some(posted)) =
                            crate::accounts::find_existing_journal(ws, &bill.journal_entry_id)
                            && posted.entry.posting_date <= cutoff
                        {
                            for line in &posted.entry.lines {
                                if line.account.as_str() == accounts::GR_IR_CLEARING {
                                    billed_fn += line.functional_debit - line.functional_credit;
                                }
                            }
                        }
                    }
                }
                if billed_fn > rec.clearing + cent {
                    issues.push(format!(
                        "Goods receipt '{}' is over-cleared in GR/IR (2110): billed clearing {} exceeds receipt accrual {} by {}",
                        rec.receipt.gr_id,
                        fmt_money_grouped(billed_fn),
                        fmt_money_grouped(rec.clearing),
                        fmt_money_grouped(billed_fn - rec.clearing)
                    ));
                }
                expected_grir_credit += (rec.clearing - billed_fn).max(Decimal::ZERO);
            }
        }
        Err(err) => {
            issues.push(format!("Goods receipt GR/IR replay failed: {err}"));
            return;
        }
    }

    // Track standalone GoodsReceiptPo / Subcontract / LandedCost receipts as well as
    // migrated OpeningStock layer value per date (which backs carried-over Dr 1300 / Cr 2110
    // IIF round-trip entries while still failing unbacked expense accruals like Dr 6300 / Cr 2110).
    let mut opening_stock_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    if let Ok(stock_evs) = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    }) {
        let rev_ids: BTreeSet<EventId> = stock_evs
            .iter()
            .filter(|e| cutoff == NaiveDate::MAX || event_effective_date(e) <= cutoff)
            .filter_map(|e| e.reverses)
            .collect();
        for ev in &stock_evs {
            if ev.reverses.is_some()
                || rev_ids.contains(&ev.id)
                || (cutoff != NaiveDate::MAX && event_effective_date(ev) > cutoff)
            {
                continue;
            }
            if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) {
                let backed_by_procure = payload
                    .order_id
                    .as_deref()
                    .is_some_and(|oid| procure_po_ids.contains(oid));
                if backed_by_procure {
                    continue;
                }
                match payload.movement_type {
                    MovementType::GoodsReceiptPo
                    | MovementType::ReceiveFromSubcontractor
                    | MovementType::LandedCostCapitalization => {
                        expected_grir_credit += payload.total_value.round_dp(2);
                    }
                    MovementType::OpeningStock => {
                        *opening_stock_by_date
                            .entry(event_effective_date(ev))
                            .or_insert(Decimal::ZERO) += payload.total_value.round_dp(2);
                    }
                    _ => {}
                }
            }
        }
    }
    if !opening_stock_by_date.is_empty()
        && let Ok(engine) = build_finance_engine(ws)
        && let Ok(journals) = engine.load_journal_entries(ws.store(), ws.company())
    {
        for je in journals.iter().filter(|j| j.posting_date <= cutoff) {
            if je.source_event_id.is_some() || procure_je_ids.contains(&je.id) {
                continue;
            }
            let mut grir_cr: Decimal = je
                .lines
                .iter()
                .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
                .map(|l| l.functional_credit - l.functional_debit)
                .sum();
            if grir_cr > Decimal::ZERO
                && let Some(covered) = procure_clearing_by_date.get_mut(&je.posting_date)
                && *covered > Decimal::ZERO
            {
                let consume = grir_cr.min(*covered);
                grir_cr -= consume;
                *covered -= consume;
            }
            let inv_dr: Decimal = je
                .lines
                .iter()
                .filter(|l| {
                    matches!(
                        l.account.as_str(),
                        accounts::INVENTORY_RAW
                            | accounts::INVENTORY_WIP
                            | accounts::INVENTORY_FG
                            | accounts::INVENTORY_Q_STOCK
                            | accounts::INVENTORY_QUARANTINE
                            | accounts::INVENTORY_AT_SUBCONTRACTOR
                    )
                })
                .map(|l| l.functional_debit - l.functional_credit)
                .sum();
            if grir_cr > Decimal::ZERO && inv_dr > Decimal::ZERO {
                if let Some(avail) = opening_stock_by_date.get_mut(&je.posting_date) {
                    let backed = grir_cr.min(inv_dr).min(*avail).max(Decimal::ZERO);
                    *avail -= backed;
                    expected_grir_credit += backed.round_dp(2);
                }
            }
        }
    }
    if let Some(ref bills) = bills_report {
        for bill in &bills.bills {
            let linked_to_procure = bill
                .receipt_id
                .as_deref()
                .is_some_and(|rid| procure_gr_ids.contains(rid));
            if linked_to_procure {
                continue;
            }
            if let Ok(Some(posted)) =
                crate::accounts::find_existing_journal(ws, &bill.journal_entry_id)
                && posted.entry.posting_date <= cutoff
            {
                for line in &posted.entry.lines {
                    if line.account.as_str() == accounts::GR_IR_CLEARING {
                        expected_grir_credit -= line.functional_debit - line.functional_credit;
                    }
                }
            }
        }
    }
    match build_finance_engine(ws)
        .and_then(|engine| engine.trial_balance(ws.store(), ws.company(), cutoff))
    {
        Ok(tb) => {
            let gl_grir_credit = -tb.account_debit_minus_credit(accounts::GR_IR_CLEARING);
            if gl_grir_credit < -cent {
                issues.push(format!(
                    "GR/IR clearing (2110) has a negative liability balance ({} {currency}); check over-cleared or mismatched goods receipts",
                    fmt_money_grouped(gl_grir_credit)
                ));
            } else if (gl_grir_credit - expected_grir_credit).abs() > cent {
                issues.push(format!(
                    "GR/IR clearing (2110) GL balance ({} {currency}) differs from open goods receipt accruals ({} {currency}) by {}",
                    fmt_money_grouped(gl_grir_credit),
                    fmt_money_grouped(expected_grir_credit),
                    fmt_money_grouped(gl_grir_credit - expected_grir_credit)
                ));
            }
        }
        Err(err) => {
            issues.push(format!("GR/IR trial balance check failed: {err}"));
        }
    }
}

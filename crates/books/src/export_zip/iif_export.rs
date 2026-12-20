//! QuickBooks Desktop `.IIF` exporter for bidirectional zero-lock-in portability.
//!
//! Exports a company's Chart of Accounts (`!ACCNT`) and balanced General Ledger entries
//! (`!TRNS` / `!SPL` / `ENDTRNS`) using exact `Decimal` amounts. Entries touching AP (`2100`)
//! or AR (`1200`) control accounts carry QuickBooks `BILL`, `BILLPMT`, `INVOICE`, or `PAYMENT`
//! transaction types with their counterparty name so re-importing into QuickBooks or Bomcad
//! preserves both General Ledger balances and open AR/AP subledger items.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    AccountCode, AccountType, ErpError, ErpResult, EventStore, JournalEntry, JournalLine, accounts,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::accounts::{AccountRole, BooksAccount, build_finance_engine};
use super::{build_gl_enrichment, export_accounts};
use crate::types::fmt_money_2;
use crate::workspace::{BooksWorkspace, sha256_hex};

/// Exported QuickBooks Desktop `.IIF` artifact with summary counts and SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickBooksIifExport {
    pub company_code: String,
    pub legal_name: String,
    pub currency: String,
    pub account_count: usize,
    pub transaction_count: usize,
    #[serde(default)]
    pub stock_layer_count: usize,
    #[serde(default)]
    pub open_receipt_count: usize,
    #[serde(default)]
    pub open_deposit_count: usize,
    pub sha256: String,
    #[serde(skip_serializing, default)]
    pub content: String,
    #[serde(skip_serializing, default)]
    pub stock_layers_csv: Option<String>,
    #[serde(skip_serializing, default)]
    pub open_receipts_csv: Option<String>,
    #[serde(skip_serializing, default)]
    pub open_deposits_csv: Option<String>,
}

/// Exports the company's Chart of Accounts and balanced journals in `[from, to]` (or all dates
/// when omitted) as QuickBooks Desktop `.IIF` tab-separated text.
pub fn export_quickbooks_iif(
    ws: &BooksWorkspace,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
) -> ErpResult<QuickBooksIifExport> {
    if let (Some(f), Some(t)) = (from, to)
        && t < f
    {
        return Err(ErpError::Validation(format!(
            "IIF export end date ({t}) cannot precede start date ({f})"
        )));
    }

    let snap = ws.snapshot()?;
    let ws = &snap.workspace;

    let verification = crate::verify::verify_workspace(ws)?;
    let blocking_failures: Vec<String> = verification
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| {
            let first = c.issues.first().map(String::as_str).unwrap_or(&c.summary);
            format!("{}: {}", c.label, first)
        })
        .collect();
    if !blocking_failures.is_empty() {
        return Err(ErpError::Validation(format!(
            "refusing IIF export because workspace verification failed ({})",
            blocking_failures.join("; ")
        )));
    }

    let engine = build_finance_engine(ws)?;
    let mut entries = engine.load_journal_entries(ws.store(), ws.company())?;
    entries.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then_with(|| a.id.cmp(&b.id)));

    let filtered: Vec<JournalEntry> = entries
        .into_iter()
        .filter(|e| from.is_none_or(|f| e.posting_date >= f) && to.is_none_or(|t| e.posting_date <= t))
        .collect();

    let as_of = to
        .or_else(|| filtered.last().map(|e| e.posting_date))
        .unwrap_or_else(|| chrono::Utc::now().date_naive());
    let catalog = export_accounts(ws, engine.coa(), &filtered, as_of)?;
    let enrich = build_gl_enrichment(ws, &filtered)?;

    // Ensure every account referenced in exported entries has a unique, clean QuickBooks name.
    let mut name_by_code: BTreeMap<AccountCode, String> = BTreeMap::new();
    let mut used_names: BTreeMap<String, usize> = BTreeMap::new();
    for acct in catalog.values() {
        let base = sanitize_iif_field(&acct.name);
        let base = if base.is_empty() {
            acct.code.as_str().to_string()
        } else {
            base
        };
        let key = base.to_ascii_lowercase();
        let count = used_names.entry(key).or_insert(0);
        *count += 1;
        let unique = if *count == 1 {
            base
        } else {
            format!("{base} ({})", acct.code.as_str())
        };
        name_by_code.insert(acct.code.clone(), unique);
    }

    let mut out = String::new();
    out.push_str("!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n");
    for acct in catalog.values() {
        let name = name_by_code
            .get(&acct.code)
            .map(String::as_str)
            .unwrap_or(acct.code.as_str());
        let accnt_type = iif_account_type(acct);
        out.push_str(&format!(
            "ACCNT\t{name}\t{accnt_type}\t{}\n",
            sanitize_iif_field(acct.code.as_str())
        ));
    }

    let func_ccy = ws.currency();
    let has_fx = filtered
        .iter()
        .any(|e| e.lines.iter().any(|l| l.currency != func_ccy));
    if has_fx {
        out.push_str("!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\tCURRENCY\tEXCHRATE\n");
        out.push_str("!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\tCURRENCY\tEXCHRATE\n");
    } else {
        out.push_str("!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\n");
        out.push_str("!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO\tDUEDATE\n");
    }
    out.push_str("!ENDTRNS\n");

    let mut next_row_id: u64 = 1;
    let mut used_trns_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut transaction_count: usize = 0;

    for entry in &filtered {
        if entry.lines.is_empty() {
            continue;
        }
        let dim_payee = entry
            .lines
            .iter()
            .find_map(|l| l.dimensions.as_ref().and_then(|d| d.custom.get("payee")))
            .map(String::as_str)
            .unwrap_or("");
        let payee = sanitize_iif_field(
            enrich
                .payee_by_je
                .get(&entry.id)
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(dim_payee),
        );
        let check_no = enrich
            .check_no_by_je
            .get(&entry.id)
            .map(|s| sanitize_iif_field(s))
            .filter(|s| !s.is_empty() && *s != entry.id);
        let doc_from_enrich = enrich
            .doc_num_by_je
            .get(&entry.id)
            .map(|s| sanitize_iif_field(s))
            .filter(|s| !s.is_empty() && *s != entry.id);
        let settled_docs: Vec<String> = enrich
            .settled_doc_by_je
            .get(&entry.id)
            .map(|docs| {
                docs.iter()
                    .map(|s| sanitize_iif_field(s))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let (trns_type, ordered_lines) = classify_and_order_lines(entry, &catalog, enrich.check_no_by_je.contains_key(&entry.id));
        let date_str = entry.posting_date.format("%m/%d/%Y").to_string();
        let due_date_str = enrich
            .due_date_by_je
            .get(&entry.id)
            .map(|d| d.format("%m/%d/%Y").to_string())
            .unwrap_or_default();
        let doc_from_ref = entry
            .reference
            .split_once(" #")
            .map(|(_, rhs)| sanitize_iif_field(rhs.split(':').next().unwrap_or(rhs)))
            .filter(|s| !s.is_empty());
        let doc_num = check_no
            .or(doc_from_enrich)
            .or(doc_from_ref)
            .unwrap_or_else(|| {
                if entry.id.starts_with("QB-IIF-") {
                    String::new()
                } else {
                    sanitize_iif_field(&entry.id)
                }
            });
        let entry_tx_ccy = ordered_lines
            .iter()
            .find(|l| l.currency != func_ccy)
            .map(|l| l.currency);
        let entry_uniform_fx = entry_tx_ccy.is_some_and(|ccy| {
            ordered_lines.iter().all(|l| l.currency == ccy)
        });
        let entry_fx_rate = if entry_uniform_fx {
            ordered_lines.iter().find_map(|l| {
                let tx_mag = (l.debit - l.credit).abs();
                let fn_mag = (l.functional_debit - l.functional_credit).abs();
                if tx_mag > Decimal::ZERO {
                    Some((fn_mag / tx_mag).round_dp(6).normalize())
                } else {
                    None
                }
            })
        } else {
            None
        };

        for (idx, line) in ordered_lines.iter().enumerate() {
            let tag = if idx == 0 { "TRNS" } else { "SPL" };
            let row_id = if idx == 0 {
                if let Some(orig) = entry
                    .id
                    .strip_prefix("QB-IIF-")
                    .map(sanitize_iif_field)
                    .filter(|s| !s.is_empty())
                    && used_trns_ids.insert(orig.clone())
                {
                    orig
                } else {
                    loop {
                        let cand = next_row_id.to_string();
                        next_row_id += 1;
                        if used_trns_ids.insert(cand.clone()) {
                            break cand;
                        }
                    }
                }
            } else {
                let id = next_row_id.to_string();
                next_row_id += 1;
                id
            };
            let row_due = if idx == 0 { due_date_str.as_str() } else { "" };
            let acct_name = name_by_code
                .get(&line.account)
                .map(String::as_str)
                .unwrap_or(line.account.as_str());
            let class_name = line
                .dimensions
                .as_ref()
                .and_then(|d| d.enterprise.as_deref().or(d.class.as_deref()))
                .map(sanitize_iif_field)
                .unwrap_or_default();
            let signed_amount = if entry_uniform_fx {
                line.debit - line.credit
            } else {
                line.functional_debit - line.functional_credit
            };
            let amt_str = fmt_money_2(signed_amount);
            let mut memo = sanitize_iif_field(if line.memo.trim().is_empty() {
                &entry.reference
            } else {
                &line.memo
            });
            if idx == 0
                && trns_type == "BILL"
                && let Some(gr_id) = enrich.receipt_id_by_je.get(&entry.id)
            {
                let clean_gr = sanitize_iif_field(gr_id);
                if !clean_gr.is_empty() && !memo.contains(&clean_gr) {
                    if memo.is_empty() {
                        memo = format!("[gr:{clean_gr}]");
                    } else {
                        memo = format!("{memo} [gr:{clean_gr}]");
                    }
                }
            }
            if idx == 0
                && matches!(trns_type, "PAYMENT" | "BILLPMT")
                && !settled_docs.is_empty()
            {
                let missing: Vec<&str> = settled_docs
                    .iter()
                    .map(String::as_str)
                    .filter(|d| !memo.contains(*d) && !doc_num.contains(*d))
                    .collect();
                if !missing.is_empty() {
                    let joined = missing.join(", ");
                    if memo.is_empty() {
                        memo = format!("Payment for {joined}");
                    } else {
                        memo = format!("{memo} [ref:{joined}]");
                    }
                }
            }
            if has_fx {
                let (ccy_col, rate_col) = if let (Some(tx_c), Some(rate)) = (entry_tx_ccy.filter(|_| entry_uniform_fx), entry_fx_rate) {
                    (tx_c.as_str().to_string(), rate.to_string())
                } else {
                    (String::new(), String::new())
                };
                out.push_str(&format!(
                    "{tag}\t{row_id}\t{trns_type}\t{date_str}\t{acct_name}\t{payee}\t{class_name}\t{amt_str}\t{doc_num}\t{memo}\t{row_due}\t{ccy_col}\t{rate_col}\n"
                ));
            } else {
                out.push_str(&format!(
                    "{tag}\t{row_id}\t{trns_type}\t{date_str}\t{acct_name}\t{payee}\t{class_name}\t{amt_str}\t{doc_num}\t{memo}\t{row_due}\n"
                ));
            }
        }
        out.push_str("ENDTRNS\n");
        transaction_count += 1;
    }

    let (stock_layer_count, stock_layers_csv) = build_stock_layers_csv(ws, to)?;
    let (open_receipt_count, open_receipts_csv) = build_open_receipts_csv(ws, to)?;
    let (open_deposit_count, open_deposits_csv) = build_open_deposits_csv(ws, as_of)?;

    let sha256 = sha256_hex(out.as_bytes());
    let details = ws.company_details();
    Ok(QuickBooksIifExport {
        company_code: details.company_code.as_str().to_string(),
        legal_name: details.legal_name.clone(),
        currency: details.currency.as_str().to_string(),
        account_count: catalog.len(),
        transaction_count,
        stock_layer_count,
        open_receipt_count,
        open_deposit_count,
        sha256,
        content: out,
        stock_layers_csv,
        open_receipts_csv,
        open_deposits_csv,
    })
}

fn build_open_receipts_csv(
    ws: &BooksWorkspace,
    as_of: Option<NaiveDate>,
) -> ErpResult<(usize, Option<String>)> {
    let cutoff = as_of.unwrap_or(NaiveDate::MAX);
    let receipts = bomcad_procure::received_goods(ws.store(), ws.company())?;
    let mut rows: Vec<[String; 17]> = Vec::new();
    let mut receipt_count = 0usize;
    let mut procure_po_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for rec in receipts.into_iter().filter(|r| r.receipt.receipt_date <= cutoff) {
        procure_po_ids.insert(rec.receipt.po_id.clone());
        receipt_count += 1;
        let r = &rec.receipt;
        let clearing = rec.clearing.round_dp(2);
        let total_ext: Decimal = r.lines.iter().map(|l| l.extended_value.amount).sum();
        let fx_rate = if total_ext > Decimal::ZERO {
            (clearing / total_ext).round_dp(6).normalize()
        } else {
            Decimal::ONE
        };
        if r.lines.is_empty() {
            rows.push([
                r.gr_id.clone(),
                r.po_id.clone(),
                r.plant.as_str().to_string(),
                r.vendor_id.as_str().to_string(),
                r.receipt_date.to_string(),
                r.currency.as_str().to_string(),
                fx_rate.to_string(),
                fmt_money_2(clearing),
                r.journal_entry_id.clone(),
                r.delivery_note.clone().unwrap_or_default(),
                "1".to_string(),
                String::new(),
                "ea".to_string(),
                "1".to_string(),
                fmt_money_2(clearing),
                fmt_money_2(clearing),
                String::new(),
            ]);
        } else {
            let line_count = r.lines.len();
            let mut allocated = Decimal::ZERO;
            for (idx, line) in r.lines.iter().enumerate() {
                let line_fn = if idx + 1 == line_count {
                    (clearing - allocated).round_dp(2)
                } else if total_ext > Decimal::ZERO {
                    let share = (clearing * line.extended_value.amount / total_ext).round_dp(2);
                    allocated += share;
                    share
                } else {
                    Decimal::ZERO
                };
                let unit_str = serde_json::to_value(line.unit)
                    .ok()
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .unwrap_or_else(|| "ea".to_string());
                rows.push([
                    r.gr_id.clone(),
                    r.po_id.clone(),
                    r.plant.as_str().to_string(),
                    r.vendor_id.as_str().to_string(),
                    r.receipt_date.to_string(),
                    r.currency.as_str().to_string(),
                    fx_rate.to_string(),
                    fmt_money_2(line_fn),
                    r.journal_entry_id.clone(),
                    r.delivery_note.clone().unwrap_or_default(),
                    line.po_line_no.to_string(),
                    line.part_id.as_str().to_string(),
                    unit_str,
                    line.quantity_received.normalize().to_string(),
                    line.unit_price.normalize().to_string(),
                    fmt_money_2(line.extended_value.amount),
                    line.storage_location.clone().unwrap_or_default(),
                ]);
            }
        }
    }

    // Also include standalone LedgerService PO/subcontract/landed-cost stock receipts outside procure.
    if let Ok(stock_evs) = ws.store().query(&bomcad_erp_core::EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    }) {
        let rev_ids: std::collections::BTreeSet<_> = stock_evs
            .iter()
            .filter_map(|e| e.reverses)
            .collect();
        for ev in stock_evs {
            if ev.reverses.is_some() || rev_ids.contains(&ev.id) {
                continue;
            }
            if let Ok(p) = serde_json::from_value::<bomcad_ledger::StockEventPayload>(ev.payload.clone())
                && p.posting_date <= cutoff
                && matches!(
                    p.movement_type,
                    bomcad_ledger::MovementType::GoodsReceiptPo
                        | bomcad_ledger::MovementType::ReceiveFromSubcontractor
                        | bomcad_ledger::MovementType::LandedCostCapitalization
                )
                && !p.order_id.as_deref().is_some_and(|oid| procure_po_ids.contains(oid))
            {
                let seq = ev.seq.unwrap_or(0);
                let gr_id = format!("GR-STK-{seq}");
                let po_id = p.order_id.clone().unwrap_or_else(|| format!("PO-STK-{seq}"));
                let key = p.dest_key.as_ref().or(p.source_key.as_ref());
                let plant = key.map(|k| k.plant.as_str().to_string()).unwrap_or_else(|| "MAIN".to_string());
                let part_id = key.map(|k| k.part_id.as_str().to_string()).unwrap_or_default();
                let sloc = key.map(|k| k.storage_location.as_str().to_string()).unwrap_or_default();
                let unit_str = serde_json::to_value(p.base_unit)
                    .ok()
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .unwrap_or_else(|| "ea".to_string());
                let val = p.total_value.round_dp(2);
                let unit_px = if p.base_qty > Decimal::ZERO {
                    (val / p.base_qty).round_dp(6).normalize()
                } else {
                    val
                };
                receipt_count += 1;
                rows.push([
                    gr_id,
                    po_id,
                    plant,
                    "VEND-STOCK".to_string(),
                    p.posting_date.to_string(),
                    p.currency.as_str().to_string(),
                    "1".to_string(),
                    fmt_money_2(val),
                    format!("STK-{seq}"),
                    p.reference.clone(),
                    "1".to_string(),
                    part_id,
                    unit_str,
                    p.base_qty.normalize().to_string(),
                    unit_px.to_string(),
                    fmt_money_2(val),
                    sloc,
                ]);
            }
        }
    }

    if rows.is_empty() {
        return Ok((0, None));
    }
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "gr_id",
        "po_id",
        "plant",
        "vendor_id",
        "receipt_date",
        "currency",
        "fx_rate",
        "clearing_amount",
        "journal_entry_id",
        "delivery_note",
        "po_line_no",
        "part_id",
        "unit",
        "quantity_received",
        "unit_price",
        "extended_value",
        "storage_location",
    ])
    .map_err(|e| ErpError::Storage(format!("open receipts csv header error: {e}")))?;
    for rec in rows {
        wtr.write_record(&rec)
            .map_err(|e| ErpError::Storage(format!("open receipts csv row error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("open receipts csv flush error: {e}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("open receipts csv utf8 error: {e}")))?;
    Ok((receipt_count, Some(text)))
}

fn build_open_deposits_csv(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<(usize, Option<String>)> {
    let deposits = crate::builds_sales::list_customer_deposits_as_of(ws, as_of)?;
    let open: Vec<_> = deposits
        .into_iter()
        .filter(|d| d.remaining_amount > Decimal::ZERO)
        .collect();
    if open.is_empty() {
        return Ok((0, None));
    }
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "deposit_id",
        "date",
        "customer_id",
        "customer_name",
        "original_amount",
        "remaining_amount",
        "deposit_account",
        "deferred_revenue_account",
        "target_revenue_account",
        "reference_order_id",
        "description",
        "journal_entry_id",
    ])
    .map_err(|e| ErpError::Storage(format!("open deposits csv header error: {e}")))?;
    for dep in &open {
        wtr.write_record([
            dep.deposit_id.as_str(),
            &dep.date.to_string(),
            dep.customer_id.as_str(),
            dep.customer_name.as_str(),
            &fmt_money_2(dep.original_amount),
            &fmt_money_2(dep.remaining_amount),
            dep.deposit_account.as_str(),
            dep.deferred_revenue_account.as_str(),
            dep.target_revenue_account
                .as_ref()
                .map(|a| a.as_str())
                .unwrap_or(""),
            dep.reference_order_id.as_deref().unwrap_or(""),
            dep.description.as_str(),
            dep.journal_entry_id.as_str(),
        ])
        .map_err(|e| ErpError::Storage(format!("open deposits csv row error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("open deposits csv flush error: {e}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("open deposits csv utf8 error: {e}")))?;
    Ok((open.len(), Some(text)))
}

fn build_stock_layers_csv(
    ws: &BooksWorkspace,
    as_of: Option<NaiveDate>,
) -> ErpResult<(usize, Option<String>)> {
    let mut events = ws.store().query(&bomcad_erp_core::EventFilter {
        company: Some(ws.company().clone()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq.unwrap_or(0));
    if let Some(cutoff) = as_of {
        events.retain(|ev| {
            let eff = ev
                .payload
                .get("posting_date")
                .and_then(|v| v.as_str())
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .unwrap_or_else(|| ev.occurred_at.date_naive());
            eff <= cutoff
        });
    }
    let ledger = bomcad_ledger::StockLedger::project_events(ws.company(), &events)?;
    let items_by_id: BTreeMap<String, bomcad_master::ItemRecord> = ws
        .store()
        .with_reader(|conn| {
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
            let mut all_items = Vec::new();
            let mut offset = 0usize;
            const PAGE_SIZE: usize = 500;
            loop {
                let page = bomcad_master::MasterStore::list::<bomcad_master::ItemRecord>(
                    conn,
                    &bomcad_master::ListQuery {
                        company: Some(ws.company().as_str().to_string()),
                        include_archived: true,
                        limit: Some(PAGE_SIZE),
                        offset,
                        ..Default::default()
                    },
                )?;
                let fetched = page.items.len();
                all_items.extend(page.items.into_iter().map(|s| s.data));
                offset += fetched;
                if fetched == 0 || (offset as u64) >= page.total {
                    break;
                }
            }
            Ok(all_items)
        })?
        .into_iter()
        .map(|it| (it.id.as_str().to_string(), it))
        .collect();

    let mut rows: Vec<(String, String, String, NaiveDate, String, [String; 19])> = Vec::new();
    let mut exported_part_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut open_layer_count = 0usize;
    for pos in ledger.positions() {
        let item = items_by_id.get(pos.key.part_id.as_str());
        let sku = item
            .map(|i| i.sku.clone())
            .unwrap_or_else(|| pos.key.part_id.as_str().to_string());
        let name = item
            .map(|i| i.name.clone())
            .unwrap_or_else(|| pos.key.part_id.as_str().to_string());
        let sell_price = item
            .map(|i| fmt_money_2(i.default_sell_price))
            .unwrap_or_else(|| "0.00".to_string());
        let rev_acct = item
            .and_then(|i| i.revenue_account.as_ref().map(|a| a.as_str()))
            .unwrap_or("")
            .to_string();
        let cogs_acct = item
            .and_then(|i| i.cogs_account.as_ref().map(|a| a.as_str()))
            .unwrap_or("")
            .to_string();
        let inv_acct = item
            .and_then(|i| i.inventory_account.as_ref().map(|a| a.as_str()))
            .unwrap_or("")
            .to_string();
        let val_method = match pos.valuation_method {
            bomcad_ledger::ValuationMethod::Fifo => "fifo",
            bomcad_ledger::ValuationMethod::MovingAverage => "moving_average",
            bomcad_ledger::ValuationMethod::StandardCost { .. } => "standard_cost",
        };
        let unit_str = serde_json::to_value(pos.base_unit)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "ea".to_string());
        for layer in &pos.layers {
            if layer.remaining_qty <= Decimal::ZERO {
                continue;
            }
            exported_part_ids.insert(pos.key.part_id.as_str().to_string());
            open_layer_count += 1;
            let inv_class = match layer.inventory_class.unwrap_or(pos.inventory_class) {
                bomcad_ledger::InventoryClass::Raw => "raw",
                bomcad_ledger::InventoryClass::Wip => "wip",
                bomcad_ledger::InventoryClass::FinishedGoods => "finished_goods",
            };
            let rec_date = layer.received_at.date_naive();
            rows.push((
                pos.key.part_id.as_str().to_string(),
                pos.key.plant.as_str().to_string(),
                pos.key.storage_location.as_str().to_string(),
                rec_date,
                layer.layer_id.clone(),
                [
                    layer.layer_id.clone(),
                    pos.key.part_id.as_str().to_string(),
                    sku.clone(),
                    name.clone(),
                    pos.key.plant.as_str().to_string(),
                    pos.key.storage_location.as_str().to_string(),
                    layer
                        .lot_id
                        .as_ref()
                        .or(pos.key.lot_id.as_ref())
                        .map(|l| l.as_str().to_string())
                        .unwrap_or_default(),
                    layer
                        .serial_no
                        .as_ref()
                        .or(pos.key.serial_no.as_ref())
                        .map(|s| s.as_str().to_string())
                        .unwrap_or_default(),
                    rec_date.to_string(),
                    unit_str.clone(),
                    layer.remaining_qty.normalize().to_string(),
                    layer.unit_cost.normalize().to_string(),
                    fmt_money_2(layer.remaining_value),
                    val_method.to_string(),
                    inv_class.to_string(),
                    sell_price.clone(),
                    rev_acct.clone(),
                    cogs_acct.clone(),
                    inv_acct.clone(),
                ],
            ));
        }
    }
    // Also preserve catalog metadata (name, SKU, standard cost, selling price, posting accounts)
    // for sold-out items.
    let fallback_date = as_of.unwrap_or_else(|| chrono::Utc::now().date_naive());
    for (part_id, item) in &items_by_id {
        if exported_part_ids.contains(part_id) {
            continue;
        }
        let unit_str = serde_json::to_value(item.base_unit)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "ea".to_string());
        rows.push((
            part_id.clone(),
            String::new(),
            String::new(),
            fallback_date,
            format!("CATALOG-{part_id}"),
            [
                format!("CATALOG-{part_id}"),
                part_id.clone(),
                item.sku.clone(),
                item.name.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                fallback_date.to_string(),
                unit_str,
                "0".to_string(),
                item.standard_unit_cost_6dp.normalize().to_string(),
                "0.00".to_string(),
                item.valuation_method
                    .clone()
                    .unwrap_or_else(|| "fifo".to_string()),
                "raw".to_string(),
                fmt_money_2(item.default_sell_price),
                item.revenue_account.as_ref().map(|a| a.as_str()).unwrap_or("").to_string(),
                item.cogs_account.as_ref().map(|a| a.as_str()).unwrap_or("").to_string(),
                item.inventory_account.as_ref().map(|a| a.as_str()).unwrap_or("").to_string(),
            ],
        ));
    }
    if rows.is_empty() {
        return Ok((0, None));
    }
    rows.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "layer_id",
        "part_id",
        "sku",
        "name",
        "plant",
        "storage_location",
        "lot_id",
        "serial_no",
        "received_date",
        "unit",
        "remaining_qty",
        "unit_cost",
        "remaining_value",
        "valuation_method",
        "inventory_class",
        "default_sell_price",
        "revenue_account",
        "cogs_account",
        "inventory_account",
    ])
    .map_err(|e| ErpError::Storage(format!("stock layers csv header error: {e}")))?;
    for (_, _, _, _, _, rec) in rows {
        wtr.write_record(&rec)
            .map_err(|e| ErpError::Storage(format!("stock layers csv row error: {e}")))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("stock layers csv flush error: {e}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("stock layers csv utf8 error: {e}")))?;
    Ok((open_layer_count, Some(text)))
}

fn sanitize_iif_field(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '\t' | '\r' | '\n' => ' ',
            other => other,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn iif_account_type(acct: &BooksAccount) -> &'static str {
    match (acct.account_type, acct.role) {
        (AccountType::Asset, AccountRole::Bank) => "BANK",
        (AccountType::Asset, AccountRole::Receivable) => "AR",
        (AccountType::Asset, AccountRole::FixedAsset) => "FIXASSET",
        (AccountType::Asset, _) => "OCASSET",
        (AccountType::ContraAsset, _) => "FIXASSET",
        (AccountType::Liability, AccountRole::Payable) => "AP",
        (AccountType::Liability, AccountRole::CreditCard) => "CCARD",
        (AccountType::Liability, AccountRole::LoanPayable) => "LTLIAB",
        (AccountType::Liability, _) => "OCLIAB",
        (AccountType::Clearing, _) => "OCLIAB",
        (AccountType::Equity, _) => "EQUITY",
        (AccountType::Revenue, _) => "INC",
        (AccountType::Expense, AccountRole::Cogs) => "COGS",
        (AccountType::Expense, _) => "EXP",
    }
}

fn is_ap_account(code: &AccountCode, catalog: &BTreeMap<AccountCode, BooksAccount>) -> bool {
    code.as_str() == accounts::ACCOUNTS_PAYABLE
        || catalog
            .get(code)
            .is_some_and(|a| a.role == AccountRole::Payable)
}

fn is_ar_account(code: &AccountCode, catalog: &BTreeMap<AccountCode, BooksAccount>) -> bool {
    code.as_str() == accounts::ACCOUNTS_RECEIVABLE
        || catalog
            .get(code)
            .is_some_and(|a| a.role == AccountRole::Receivable)
}

fn is_bank_or_cash_account(code: &AccountCode, catalog: &BTreeMap<AccountCode, BooksAccount>) -> bool {
    code.as_str() == accounts::CASH
        || code.as_str() == accounts::UNDEPOSITED_FUNDS
        || catalog
            .get(code)
            .is_some_and(|a| matches!(a.role, AccountRole::Bank | AccountRole::UndepositedFunds))
}

fn classify_and_order_lines<'a>(
    entry: &'a JournalEntry,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    has_check_number: bool,
) -> (&'static str, Vec<&'a JournalLine>) {
    let mut lines: Vec<&'a JournalLine> = entry.lines.iter().collect();

    if let Some(idx) = lines
        .iter()
        .position(|l| l.credit > Decimal::ZERO && is_ap_account(&l.account, catalog))
    {
        if idx > 0 {
            let primary = lines.remove(idx);
            lines.insert(0, primary);
        }
        return ("BILL", lines);
    }
    if let Some(idx) = lines
        .iter()
        .position(|l| l.debit > Decimal::ZERO && is_ap_account(&l.account, catalog))
    {
        if let Some(bank_idx) = lines
            .iter()
            .position(|l| l.credit > Decimal::ZERO && is_bank_or_cash_account(&l.account, catalog))
        {
            if bank_idx > 0 {
                let primary = lines.remove(bank_idx);
                lines.insert(0, primary);
            }
        } else if idx > 0 {
            let primary = lines.remove(idx);
            lines.insert(0, primary);
        }
        return ("BILLPMT", lines);
    }
    if let Some(idx) = lines
        .iter()
        .position(|l| l.debit > Decimal::ZERO && is_ar_account(&l.account, catalog))
    {
        if idx > 0 {
            let primary = lines.remove(idx);
            lines.insert(0, primary);
        }
        return ("INVOICE", lines);
    }
    if lines
        .iter()
        .any(|l| l.credit > Decimal::ZERO && is_ar_account(&l.account, catalog))
    {
        if let Some(bank_idx) = lines
            .iter()
            .position(|l| l.debit > Decimal::ZERO && is_bank_or_cash_account(&l.account, catalog))
            && bank_idx > 0
        {
            let primary = lines.remove(bank_idx);
            lines.insert(0, primary);
        }
        return ("PAYMENT", lines);
    }
    if has_check_number {
        if let Some(bank_idx) = lines
            .iter()
            .position(|l| is_bank_or_cash_account(&l.account, catalog))
            && bank_idx > 0
        {
            let primary = lines.remove(bank_idx);
            lines.insert(0, primary);
        }
        return ("CHECK", lines);
    }
    ("GENERAL JOURNAL", lines)
}

//! Traces cash settlements of general-journal AR/AP entries that lack subledger
//! (`ar.invoice_posted` / `ap.invoice_posted`) links so cash-basis P&L and Schedule F
//! never lose collected sales or paid bills entered as manual/general journals.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{AccountCode, AccountType, JournalEntry};
use bomcad_finance::ChartOfAccounts;
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::accounts::BooksAccount;

use super::{is_cash_basis_excluded_asset, is_cash_basis_excluded_payable, is_opening_journal};

struct UnlinkedOrigin {
    je_id: String,
    posting_date: NaiveDate,
    is_ar: bool,
    total: Decimal,
    remaining: Decimal,
    tokens: BTreeSet<String>,
}

/// Matched origination slice `(is_ar, orig_je_id, orig_total, settled_amount, sign)`.
pub(super) type TracedGlSlice = (bool, String, Decimal, Decimal, Decimal);

pub(super) struct UnlinkedGlTracer {
    origins: Vec<UnlinkedOrigin>,
    settled_by_je: BTreeMap<String, Vec<(bool, String, Decimal, Decimal)>>,
}

fn extract_match_tokens(entry: &JournalEntry) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |s: &str| {
        for raw in s.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
            let tok = raw.trim_matches(|c: char| c == '-' || c == '_').to_ascii_lowercase();
            if tok.len() >= 3
                && !matches!(
                    tok.as_str(),
                    "general"
                        | "journal"
                        | "entry"
                        | "payment"
                        | "invoice"
                        | "bill"
                        | "check"
                        | "deposit"
                        | "the"
                        | "for"
                        | "and"
                        | "from"
                        | "paid"
                        | "recv"
                        | "ar"
                        | "ap"
                )
            {
                out.insert(tok);
            }
        }
    };
    add(&entry.reference);
    for l in &entry.lines {
        add(&l.memo);
    }
    out
}

impl UnlinkedGlTracer {
    pub(super) fn build(
        entries: &[JournalEntry],
        coa: &ChartOfAccounts,
        catalog: &BTreeMap<AccountCode, BooksAccount>,
        opening_ids: &BTreeSet<String>,
        ar_inv_je_ids: &BTreeSet<String>,
        ap_inv_je_ids: &BTreeSet<String>,
    ) -> Self {
        let reversed_ids: BTreeSet<&str> = entries
            .iter()
            .filter_map(|e| e.reverses_entry_id.as_deref())
            .collect();
        let mut origins = Vec::new();
        for entry in entries {
            if is_opening_journal(entry, opening_ids)
                || bomcad_finance::is_year_end_closing_entry(entry, coa)
                || entry.reverses_entry_id.is_some()
                || reversed_ids.contains(entry.id.as_str())
                || ar_inv_je_ids.contains(&entry.id)
                || ap_inv_je_ids.contains(&entry.id)
            {
                continue;
            }
            let has_pnl = entry
                .lines
                .iter()
                .any(|l| matches!(coa.classify(&l.account), AccountType::Revenue | AccountType::Expense));
            if !has_pnl {
                continue;
            }
            let dr_ar: Decimal = entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_asset(catalog, &l.account))
                .map(|l| l.functional_debit - l.functional_credit)
                .sum();
            let cr_ap: Decimal = entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_payable(catalog, &l.account))
                .map(|l| l.functional_credit - l.functional_debit)
                .sum();
            if dr_ar > Decimal::ZERO {
                origins.push(UnlinkedOrigin {
                    je_id: entry.id.clone(),
                    posting_date: entry.posting_date,
                    is_ar: true,
                    total: dr_ar.round_dp(2),
                    remaining: dr_ar.round_dp(2),
                    tokens: extract_match_tokens(entry),
                });
            }
            if cr_ap > Decimal::ZERO {
                origins.push(UnlinkedOrigin {
                    je_id: entry.id.clone(),
                    posting_date: entry.posting_date,
                    is_ar: false,
                    total: cr_ap.round_dp(2),
                    remaining: cr_ap.round_dp(2),
                    tokens: extract_match_tokens(entry),
                });
            }
        }
        Self {
            origins,
            settled_by_je: BTreeMap::new(),
        }
    }

    pub(super) fn has_origins(&self) -> bool {
        !self.origins.is_empty()
    }

    /// Traces a cash journal that clears AR (`Cr 1200`) or AP (`Dr 2100`) without a subledger
    /// receipt/payment link (or reverses a previously traced GL settlement).
    pub(super) fn trace_settlement(
        &mut self,
        entry: &JournalEntry,
        catalog: &BTreeMap<AccountCode, BooksAccount>,
    ) -> Vec<TracedGlSlice> {
        if let Some(orig_id) = entry.reverses_entry_id.as_deref()
            && let Some(prev) = self.settled_by_je.get(orig_id)
        {
            return prev
                .iter()
                .map(|(is_ar, o_id, o_tot, amt)| (*is_ar, o_id.clone(), *o_tot, *amt, -Decimal::ONE))
                .collect();
        }
        if self.origins.is_empty() {
            return Vec::new();
        }
        let cr_ar: Decimal = entry
            .lines
            .iter()
            .filter(|l| is_cash_basis_excluded_asset(catalog, &l.account))
            .map(|l| l.functional_credit - l.functional_debit)
            .sum::<Decimal>()
            .round_dp(2);
        let dr_ap: Decimal = entry
            .lines
            .iter()
            .filter(|l| is_cash_basis_excluded_payable(catalog, &l.account))
            .map(|l| l.functional_debit - l.functional_credit)
            .sum::<Decimal>()
            .round_dp(2);

        let settle_tokens = extract_match_tokens(entry);
        let mut matched: Vec<(bool, String, Decimal, Decimal)> = Vec::new();

        for (is_ar, target_amt) in [(true, cr_ar), (false, dr_ap)] {
            if target_amt <= Decimal::ZERO {
                continue;
            }
            let mut ranked: Vec<(usize, usize, bool, NaiveDate, String)> = self
                .origins
                .iter()
                .enumerate()
                .filter(|(_, o)| {
                    o.is_ar == is_ar
                        && o.remaining > Decimal::ZERO
                        && o.posting_date <= entry.posting_date
                })
                .map(|(idx, o)| {
                    let overlap = o.tokens.intersection(&settle_tokens).count();
                    let exact_amt = o.remaining == target_amt;
                    (idx, overlap, exact_amt, o.posting_date, o.je_id.clone())
                })
                .collect();
            ranked.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.3.cmp(&b.3))
                    .then_with(|| a.4.cmp(&b.4))
            });
            let mut rem = target_amt;
            for (idx, _, _, _, _) in ranked {
                if rem <= Decimal::ZERO {
                    break;
                }
                let origin = &mut self.origins[idx];
                let take = rem.min(origin.remaining).round_dp(2);
                if take <= Decimal::ZERO {
                    continue;
                }
                origin.remaining = (origin.remaining - take).round_dp(2);
                rem = (rem - take).round_dp(2);
                matched.push((is_ar, origin.je_id.clone(), origin.total, take));
            }
        }

        if !matched.is_empty() {
            self.settled_by_je.insert(entry.id.clone(), matched.clone());
        }
        matched
            .into_iter()
            .map(|(is_ar, o_id, o_tot, amt)| (is_ar, o_id, o_tot, amt, Decimal::ONE))
            .collect()
    }
}

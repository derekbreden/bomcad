//! Traces cash settlements of general-journal AR/AP entries that lack subledger
//! (`ar.invoice_posted` / `ap.invoice_posted`) links so cash-basis P&L and Schedule F
//! never lose collected sales or paid bills entered as manual/general journals.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{AccountCode, AccountType, CostCenter, DimensionTags, JournalEntry, WbsId, accounts};
use bomcad_finance::ChartOfAccounts;
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::accounts::{AccountRole, BooksAccount};

use super::{
    RecognizedPnlLine, extract_line_physical_qty, is_cash_basis_excluded_asset,
    is_cash_basis_excluded_payable, is_opening_journal,
};

struct UnlinkedOrigin {
    je_id: String,
    posting_date: NaiveDate,
    is_ar: bool,
    /// `true` when this journal *increases* AR (`Dr 1200`) or AP (`Cr 2100`), such as an
    /// unlinked invoice/bill or a separate AP FX loss adjustment (`Dr 6110 / Cr 2100`);
    /// `false` when it *reduces* AR (`Cr 1200`) or AP (`Dr 2100`), such as an AP FX gain
    /// adjustment (`Dr 2100 / Cr 4910`).
    increases_balance: bool,
    total: Decimal,
    remaining: Decimal,
    tokens: BTreeSet<String>,
}

/// Matched origination slice `(is_ar, orig_je_id, orig_total, settled_amount, sign)`.
pub(super) type TracedGlSlice = (bool, String, Decimal, Decimal, Decimal);

pub(super) struct UnlinkedGlTracer {
    origins: Vec<UnlinkedOrigin>,
    settled_by_je: BTreeMap<String, Vec<(bool, String, Decimal, Decimal)>>,
    /// Cash excess/shortfall on subledger settlements that occurred before a later-dated
    /// standalone adjustment journal (e.g. a Feb 16 FX loss/gain journal closing a Feb 15 payment).
    pending_ap_excess: Decimal,
    pending_ap_shortfall: Decimal,
    pending_ar_excess: Decimal,
    pending_ar_shortfall: Decimal,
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
            let ar_net: Decimal = entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_asset(catalog, &l.account))
                .map(|l| l.functional_debit - l.functional_credit)
                .sum();
            let ap_net: Decimal = entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_payable(catalog, &l.account))
                .map(|l| l.functional_credit - l.functional_debit)
                .sum();
            let touches_settlement = entry.lines.iter().any(|l| {
                matches!(
                    l.account.as_str(),
                    accounts::CASH
                        | accounts::UNDEPOSITED_FUNDS
                        | accounts::PROCESSOR_CLEARING
                        | accounts::CREDIT_CARD
                        | accounts::OPERATING_LOC
                ) || catalog.get(&l.account).is_some_and(|a| a.role.is_settlement_like())
            });
            if !ar_net.is_zero() && !touches_settlement {
                let abs = ar_net.abs().round_dp(2);
                origins.push(UnlinkedOrigin {
                    je_id: entry.id.clone(),
                    posting_date: entry.posting_date,
                    is_ar: true,
                    increases_balance: ar_net > Decimal::ZERO,
                    total: abs,
                    remaining: abs,
                    tokens: extract_match_tokens(entry),
                });
            }
            if !ap_net.is_zero() && !touches_settlement {
                let abs = ap_net.abs().round_dp(2);
                origins.push(UnlinkedOrigin {
                    je_id: entry.id.clone(),
                    posting_date: entry.posting_date,
                    is_ar: false,
                    increases_balance: ap_net > Decimal::ZERO,
                    total: abs,
                    remaining: abs,
                    tokens: extract_match_tokens(entry),
                });
            }
        }
        Self {
            origins,
            settled_by_je: BTreeMap::new(),
            pending_ap_excess: Decimal::ZERO,
            pending_ap_shortfall: Decimal::ZERO,
            pending_ar_excess: Decimal::ZERO,
            pending_ar_shortfall: Decimal::ZERO,
        }
    }

    pub(super) fn has_origins(&self) -> bool {
        !self.origins.is_empty()
    }

    fn match_origins(
        &mut self,
        entry: &JournalEntry,
        is_ar: bool,
        increases_balance: bool,
        target_amt: Decimal,
    ) -> (Vec<(bool, String, Decimal, Decimal)>, Decimal) {
        let target_amt = target_amt.round_dp(2);
        if target_amt <= Decimal::ZERO || self.origins.is_empty() {
            return (Vec::new(), target_amt.max(Decimal::ZERO));
        }
        let settle_tokens = extract_match_tokens(entry);
        let mut ranked: Vec<(usize, usize, bool, NaiveDate, String)> = self
            .origins
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                o.is_ar == is_ar
                    && o.increases_balance == increases_balance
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
        let mut matched = Vec::new();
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
        (matched, rem)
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

        let mut matched: Vec<(bool, String, Decimal, Decimal)> = Vec::new();
        for (is_ar, target_amt) in [(true, cr_ar), (false, dr_ap)] {
            let (m, _) = self.match_origins(entry, is_ar, true, target_amt);
            matched.extend(m);
        }

        if !matched.is_empty() {
            self.settled_by_je.insert(entry.id.clone(), matched.clone());
        }
        matched
            .into_iter()
            .map(|(is_ar, o_id, o_tot, amt)| (is_ar, o_id, o_tot, amt, Decimal::ONE))
            .collect()
    }

    /// Traces any residual AR/AP movement on a subledger receipt/payment journal beyond the
    /// originating invoice/bill's booked amount — e.g., a separate realized FX loss journal
    /// (`Dr 6110 / Cr 2100 $4`) cleared alongside a `$119` AP cash payment of a `$115` bill,
    /// or a separate realized FX gain journal (`Dr 2100 / Cr 4910 $4`) paired with a `$111`
    /// cash payment settling a `$115` bill.
    pub(super) fn trace_subledger_residual(
        &mut self,
        entry: &JournalEntry,
        is_ar: bool,
        subledger_settled: Decimal,
        sign: Decimal,
        catalog: &BTreeMap<AccountCode, BooksAccount>,
    ) -> Vec<TracedGlSlice> {
        if sign < Decimal::ZERO {
            if let Some(orig_id) = entry.reverses_entry_id.as_deref()
                && let Some(prev) = self.settled_by_je.get(orig_id)
            {
                return prev
                    .iter()
                    .map(|(ar, o_id, o_tot, amt)| (*ar, o_id.clone(), *o_tot, *amt, -Decimal::ONE))
                    .collect();
            }
            return Vec::new();
        }
        let gl_settled: Decimal = if is_ar {
            entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_asset(catalog, &l.account))
                .map(|l| l.functional_credit - l.functional_debit)
                .sum::<Decimal>()
                .round_dp(2)
        } else {
            entry
                .lines
                .iter()
                .filter(|l| is_cash_basis_excluded_payable(catalog, &l.account))
                .map(|l| l.functional_debit - l.functional_credit)
                .sum::<Decimal>()
                .round_dp(2)
        };
        let delta = (gl_settled - subledger_settled.round_dp(2)).round_dp(2);
        if delta.is_zero() {
            return Vec::new();
        }
        let (increases_balance, target) = if delta > Decimal::ZERO {
            (true, delta)
        } else {
            (false, -delta)
        };
        let (matched, leftover) = self.match_origins(entry, is_ar, increases_balance, target);
        if leftover > Decimal::ZERO {
            match (is_ar, increases_balance) {
                (false, true) => self.pending_ap_excess += leftover,
                (false, false) => self.pending_ap_shortfall += leftover,
                (true, true) => self.pending_ar_excess += leftover,
                (true, false) => self.pending_ar_shortfall += leftover,
            }
        }
        if !matched.is_empty() {
            self.settled_by_je.insert(entry.id.clone(), matched.clone());
        }
        matched
            .into_iter()
            .map(|(ar, o_id, o_tot, amt)| (ar, o_id, o_tot, amt, Decimal::ONE))
            .collect()
    }

    /// Settles a standalone AR/AP adjustment journal (e.g. a realized FX loss/gain journal)
    /// posted *after* the cash settlement that already paid/received the difference.
    pub(super) fn settle_deferred_origin_if_prepaid(
        &mut self,
        entry: &JournalEntry,
    ) -> Vec<TracedGlSlice> {
        let mut out = Vec::new();
        for origin in &mut self.origins {
            if origin.je_id != entry.id || origin.remaining <= Decimal::ZERO {
                continue;
            }
            let pool = match (origin.is_ar, origin.increases_balance) {
                (false, true) => &mut self.pending_ap_excess,
                (false, false) => &mut self.pending_ap_shortfall,
                (true, true) => &mut self.pending_ar_excess,
                (true, false) => &mut self.pending_ar_shortfall,
            };
            let take = origin.remaining.min(*pool).round_dp(2);
            if take > Decimal::ZERO {
                origin.remaining = (origin.remaining - take).round_dp(2);
                *pool = (*pool - take).round_dp(2);
                out.push((
                    origin.is_ar,
                    origin.je_id.clone(),
                    origin.total,
                    take,
                    Decimal::ONE,
                ));
            }
        }
        out
    }
}

struct DeferredTaxSlice {
    orig_je_id: String,
    posting_date: NaiveDate,
    liability_account: AccountCode,
    expense_account: AccountCode,
    remaining: Decimal,
    dimensions: Option<DimensionTags>,
    cost_center: Option<CostCenter>,
    wbs: Option<WbsId>,
}

#[derive(Clone)]
struct SettledTaxSlice {
    orig_je_id: String,
    liability_account: AccountCode,
    expense_account: AccountCode,
    amount: Decimal,
    dimensions: Option<DimensionTags>,
    cost_center: Option<CostCenter>,
    wbs: Option<WbsId>,
}

/// Defers accrued employer payroll taxes funded by unpaid payroll-tax liabilities (e.g. `Dr 6290 / Cr 2230`)
/// out of accrual-date cash P&L and recognizes them FIFO when the liability is remitted in cash
/// (`Dr 2230 / Cr 1100`), handling combined payroll journals, split accrual journals, partial remittances,
/// and reversals identically.
pub(super) struct AccruedPayrollTaxTracer {
    has_any_origin: bool,
    /// Per originating journal ID: `(line_index -> deferred_expense_amount)` and liability BS deltas.
    deferrals_by_je: BTreeMap<String, (BTreeMap<usize, Decimal>, Vec<(AccountCode, Decimal)>)>,
    /// Chronological FIFO queue of unpaid deferred employer payroll tax slices.
    queue: Vec<DeferredTaxSlice>,
    /// Per remittance journal ID: slices settled by that remittance (for clean reversals).
    settled_by_je: BTreeMap<String, Vec<SettledTaxSlice>>,
}

fn is_employer_payroll_tax_expense(
    coa: &ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
    line_memo: &str,
) -> bool {
    if coa.classify(code) != AccountType::Expense {
        return false;
    }
    let memo_lc = line_memo.to_ascii_lowercase();
    if memo_lc.contains("employer")
        && (memo_lc.contains("tax") || memo_lc.contains("fica") || memo_lc.contains("futa") || memo_lc.contains("943") || memo_lc.contains("941"))
    {
        return true;
    }
    if let Some(acct) = catalog.get(code) {
        let name = acct.name.to_ascii_lowercase();
        let hint = acct
            .tax_line_hint
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let hay = format!("{name} {hint}");
        if hay.contains("payroll tax")
            || hay.contains("employer tax")
            || hay.contains("employer payroll")
            || hay.contains("fica")
            || hay.contains("futa")
            || hay.contains("suta")
            || hay.contains("unemployment")
            || hay.contains("medicare")
            || hay.contains("social security")
            || hay.contains("form 941")
            || hay.contains("form 943")
            || hay.contains("farm tax")
            || hay.contains("line 29")
            || (name.contains("tax") && !name.contains("sales tax"))
        {
            return true;
        }
        return false;
    }
    code.as_str() == "6290"
}

fn is_strict_employer_tax_liability(
    coa: &ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if coa.classify(code) != AccountType::Liability
        || is_cash_basis_excluded_payable(catalog, code)
    {
        return false;
    }
    if let Some(acct) = catalog.get(code) {
        if matches!(
            acct.role,
            AccountRole::Payable
                | AccountRole::CreditCard
                | AccountRole::OperatingLoc
                | AccountRole::LoanPayable
                | AccountRole::DeferredRevenue
                | AccountRole::ReceiptClearing
        ) {
            return false;
        }
        let lc = acct.name.to_ascii_lowercase();
        if lc.contains("sales tax") || lc.contains("deposit") || lc.contains("withholding") {
            return false;
        }
        if code.as_str() == accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
            || lc.contains("employer payroll")
            || lc.contains("employer tax")
            || lc.contains("payroll tax")
            || lc.contains("fica")
            || lc.contains("futa")
            || lc.contains("suta")
            || lc.contains("unemployment")
            || lc.contains("941")
            || lc.contains("943")
        {
            return true;
        }
        return false;
    }
    code.as_str() == accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
}

fn is_general_payroll_liability(
    coa: &ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if coa.classify(code) != AccountType::Liability
        || is_cash_basis_excluded_payable(catalog, code)
        || code.as_str() == accounts::TAX_PAYABLE
    {
        return false;
    }
    if let Some(acct) = catalog.get(code) {
        if matches!(
            acct.role,
            AccountRole::Payable
                | AccountRole::CreditCard
                | AccountRole::OperatingLoc
                | AccountRole::LoanPayable
                | AccountRole::DeferredRevenue
                | AccountRole::ReceiptClearing
        ) {
            return false;
        }
        let lc = acct.name.to_ascii_lowercase();
        if lc.contains("sales tax") || lc.contains("deposit") {
            return false;
        }
        return matches!(acct.role, AccountRole::PayrollLiability | AccountRole::TaxPayable)
            || lc.contains("payroll")
            || lc.contains("accrued tax")
            || lc.contains("accrued expense");
    }
    matches!(
        code.as_str(),
        accounts::WITHHOLDING_TAX_PAYABLE | accounts::EMPLOYER_PAYROLL_TAX_PAYABLE | "2210" | "2250"
    )
}

impl AccruedPayrollTaxTracer {
    pub(super) fn build(
        entries: &[JournalEntry],
        coa: &ChartOfAccounts,
        catalog: &BTreeMap<AccountCode, BooksAccount>,
        opening_ids: &BTreeSet<String>,
        ar_inv_je_ids: &BTreeSet<String>,
        ap_inv_je_ids: &BTreeSet<String>,
    ) -> Self {
        let mut deferrals_by_je: BTreeMap<
            String,
            (BTreeMap<usize, Decimal>, Vec<(AccountCode, Decimal)>),
        > = BTreeMap::new();
        let mut has_any_origin = false;
        let is_settle = |code: &AccountCode| {
            matches!(
                code.as_str(),
                accounts::CASH | accounts::UNDEPOSITED_FUNDS | accounts::PROCESSOR_CLEARING | accounts::CREDIT_CARD | accounts::OPERATING_LOC
            ) || catalog.get(code).is_some_and(|a| a.role.is_settlement_like())
        };

        for entry in entries {
            if is_opening_journal(entry, opening_ids)
                || bomcad_finance::is_year_end_closing_entry(entry, coa)
                || entry.reverses_entry_id.is_some()
                || ar_inv_je_ids.contains(&entry.id)
                || ap_inv_je_ids.contains(&entry.id)
            {
                continue;
            }
            let touches_ar_ap = entry.lines.iter().any(|l| {
                is_cash_basis_excluded_asset(catalog, &l.account)
                    || is_cash_basis_excluded_payable(catalog, &l.account)
            });
            if touches_ar_ap {
                continue;
            }

            let emp_tax_lines: Vec<(usize, Decimal)> = entry
                .lines
                .iter()
                .enumerate()
                .filter_map(|(idx, l)| {
                    if !is_employer_payroll_tax_expense(coa, catalog, &l.account, &l.memo) {
                        return None;
                    }
                    let dr = (l.functional_debit - l.functional_credit).round_dp(2);
                    (dr > Decimal::ZERO).then_some((idx, dr))
                })
                .collect();
            if emp_tax_lines.is_empty() {
                continue;
            }
            let emp_tax_total: Decimal = emp_tax_lines.iter().map(|(_, a)| *a).sum();

            let touches_settlement = entry.lines.iter().any(|l| is_settle(&l.account));
            let mut strict_liabs: Vec<(AccountCode, Decimal)> = Vec::new();
            let mut general_liabs: Vec<(AccountCode, Decimal)> = Vec::new();
            for l in &entry.lines {
                let cr = (l.functional_credit - l.functional_debit).round_dp(2);
                if cr <= Decimal::ZERO {
                    continue;
                }
                if is_strict_employer_tax_liability(coa, catalog, &l.account) {
                    strict_liabs.push((l.account.clone(), cr));
                } else if is_general_payroll_liability(coa, catalog, &l.account) {
                    general_liabs.push((l.account.clone(), cr));
                }
            }

            let target_liabs: Vec<(AccountCode, Decimal)> = if !strict_liabs.is_empty() {
                strict_liabs
            } else if !general_liabs.is_empty() {
                if touches_settlement {
                    let other_exp_dr: Decimal = entry
                        .lines
                        .iter()
                        .enumerate()
                        .filter(|(idx, l)| {
                            coa.classify(&l.account) == AccountType::Expense
                                && !emp_tax_lines.iter().any(|(eidx, _)| eidx == idx)
                        })
                        .map(|(_, l)| (l.functional_debit - l.functional_credit).max(Decimal::ZERO))
                        .sum();
                    let net_bank_cr: Decimal = entry
                        .lines
                        .iter()
                        .filter(|l| is_settle(&l.account))
                        .map(|l| l.functional_credit - l.functional_debit)
                        .sum();
                    let withholding_share = (other_exp_dr - net_bank_cr).max(Decimal::ZERO);
                    let mut skip = withholding_share;
                    let mut rem_liabs = Vec::new();
                    for (acct, cr) in general_liabs {
                        let used = cr.min(skip);
                        skip -= used;
                        let avail = (cr - used).round_dp(2);
                        if avail > Decimal::ZERO {
                            rem_liabs.push((acct, avail));
                        }
                    }
                    rem_liabs
                } else {
                    general_liabs
                }
            } else {
                Vec::new()
            };

            let liab_cap: Decimal = target_liabs.iter().map(|(_, a)| *a).sum();
            let defer_total = emp_tax_total.min(liab_cap).round_dp(2);
            if defer_total <= Decimal::ZERO {
                continue;
            }

            let mut line_map: BTreeMap<usize, Decimal> = BTreeMap::new();
            let mut rem_exp = defer_total;
            for (idx, dr) in &emp_tax_lines {
                if rem_exp <= Decimal::ZERO {
                    break;
                }
                let take = (*dr).min(rem_exp).round_dp(2);
                if take > Decimal::ZERO {
                    line_map.insert(*idx, take);
                    rem_exp = (rem_exp - take).round_dp(2);
                }
            }
            let mut liab_deltas: Vec<(AccountCode, Decimal)> = Vec::new();
            let mut rem_liab = defer_total;
            for (acct, cr) in target_liabs {
                if rem_liab <= Decimal::ZERO {
                    break;
                }
                let take = cr.min(rem_liab).round_dp(2);
                if take > Decimal::ZERO {
                    liab_deltas.push((acct, -take));
                    rem_liab = (rem_liab - take).round_dp(2);
                }
            }
            if !line_map.is_empty() && !liab_deltas.is_empty() {
                has_any_origin = true;
                deferrals_by_je.insert(entry.id.clone(), (line_map, liab_deltas));
            }
        }

        Self {
            has_any_origin,
            deferrals_by_je,
            queue: Vec::new(),
            settled_by_je: BTreeMap::new(),
        }
    }

    pub(super) fn has_origins(&self) -> bool {
        self.has_any_origin
    }

    /// Processes an entry in chronological order: queues deferred employer payroll tax accruals,
    /// cancels accruals on reversal, and settles queued employer payroll taxes FIFO on cash
    /// remittance. Returns `(deferred_expense_by_line, settled_pnl_lines, cash_bs_liability_deltas)`.
    pub(super) fn process_entry(
        &mut self,
        entry: &JournalEntry,
        touches_settlement: bool,
    ) -> (
        BTreeMap<usize, Decimal>,
        Vec<RecognizedPnlLine>,
        Vec<(AccountCode, Decimal)>,
    ) {
        if !self.has_any_origin {
            return (BTreeMap::new(), Vec::new(), Vec::new());
        }

        // 1. Reversal of an originating accrual cancels its deferred slices instead of posting negative cash expense.
        if let Some(orig_id) = entry.reverses_entry_id.as_deref() {
            if let Some((orig_lines, orig_liabs)) = self.deferrals_by_je.get(orig_id).cloned() {
                let mut cancel_by_line: BTreeMap<usize, Decimal> = BTreeMap::new();
                for (orig_idx, amt) in orig_lines {
                    if let Some(orig_line) = entry.lines.get(orig_idx) {
                        let cr = (orig_line.functional_credit - orig_line.functional_debit).round_dp(2);
                        if cr > Decimal::ZERO {
                            cancel_by_line.insert(orig_idx, -amt.min(cr));
                        }
                    }
                }
                for slice in &mut self.queue {
                    if slice.orig_je_id == orig_id {
                        slice.remaining = Decimal::ZERO;
                    }
                }
                let rev_liabs: Vec<(AccountCode, Decimal)> =
                    orig_liabs.into_iter().map(|(a, d)| (a, -d)).collect();
                return (cancel_by_line, Vec::new(), rev_liabs);
            }
            if let Some(prev_settled) = self.settled_by_je.get(orig_id).cloned() {
                let mut rev_pnl = Vec::new();
                let mut rev_bs = Vec::new();
                for s in prev_settled {
                    self.queue.push(DeferredTaxSlice {
                        orig_je_id: s.orig_je_id.clone(),
                        posting_date: entry.posting_date,
                        liability_account: s.liability_account.clone(),
                        expense_account: s.expense_account.clone(),
                        remaining: s.amount,
                        dimensions: s.dimensions.clone(),
                        cost_center: s.cost_center.clone(),
                        wbs: s.wbs.clone(),
                    });
                    let (qty, unit) = extract_line_physical_qty(s.dimensions.as_ref(), false);
                    rev_pnl.push(RecognizedPnlLine {
                        entry_id: entry.id.clone(),
                        source_id: Some(s.orig_je_id),
                        account: s.expense_account,
                        signed_amount: -s.amount,
                        dimensions: s.dimensions,
                        cost_center: s.cost_center,
                        wbs: s.wbs,
                        is_revenue: false,
                        quantity: qty,
                        unit,
                    });
                    rev_bs.push((s.liability_account, -s.amount));
                }
                return (BTreeMap::new(), rev_pnl, rev_bs);
            }
        }

        // 2. Originating accrual: defer liability-funded employer payroll tax lines and enqueue FIFO.
        if let Some((line_map, liab_deltas)) = self.deferrals_by_je.get(&entry.id).cloned() {
            let mut liab_rem: Vec<(AccountCode, Decimal)> = liab_deltas
                .iter()
                .map(|(a, d)| (a.clone(), -*d))
                .collect();
            for (&line_idx, &amt) in &line_map {
                let mut rem = amt;
                let line = &entry.lines[line_idx];
                for (liab_acct, avail) in &mut liab_rem {
                    if rem <= Decimal::ZERO {
                        break;
                    }
                    let take = rem.min(*avail).round_dp(2);
                    if take <= Decimal::ZERO {
                        continue;
                    }
                    *avail = (*avail - take).round_dp(2);
                    rem = (rem - take).round_dp(2);
                    self.queue.push(DeferredTaxSlice {
                        orig_je_id: entry.id.clone(),
                        posting_date: entry.posting_date,
                        liability_account: liab_acct.clone(),
                        expense_account: line.account.clone(),
                        remaining: take,
                        dimensions: line.dimensions.clone(),
                        cost_center: line.cost_center.clone(),
                        wbs: line.wbs.clone(),
                    });
                }
            }
            return (line_map, Vec::new(), liab_deltas);
        }

        // 3. Cash remittance debiting a tracked payroll-tax liability settles queued slices FIFO.
        if touches_settlement && !self.queue.is_empty() {
            let mut dr_by_liab: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            for l in &entry.lines {
                let dr = (l.functional_debit - l.functional_credit).round_dp(2);
                if dr > Decimal::ZERO {
                    *dr_by_liab.entry(l.account.clone()).or_insert(Decimal::ZERO) += dr;
                }
            }
            let mut settled_pnl = Vec::new();
            let mut settled_bs = Vec::new();
            let mut recorded = Vec::new();
            for (liab_acct, mut dr_rem) in dr_by_liab {
                for slice in &mut self.queue {
                    if dr_rem <= Decimal::ZERO {
                        break;
                    }
                    if slice.liability_account != liab_acct
                        || slice.remaining <= Decimal::ZERO
                        || slice.posting_date > entry.posting_date
                    {
                        continue;
                    }
                    let take = dr_rem.min(slice.remaining).round_dp(2);
                    if take <= Decimal::ZERO {
                        continue;
                    }
                    slice.remaining = (slice.remaining - take).round_dp(2);
                    dr_rem = (dr_rem - take).round_dp(2);
                    let (qty, unit) = extract_line_physical_qty(slice.dimensions.as_ref(), false);
                    settled_pnl.push(RecognizedPnlLine {
                        entry_id: entry.id.clone(),
                        source_id: Some(slice.orig_je_id.clone()),
                        account: slice.expense_account.clone(),
                        signed_amount: take,
                        dimensions: slice.dimensions.clone(),
                        cost_center: slice.cost_center.clone(),
                        wbs: slice.wbs.clone(),
                        is_revenue: false,
                        quantity: qty,
                        unit,
                    });
                    settled_bs.push((liab_acct.clone(), take));
                    recorded.push(SettledTaxSlice {
                        orig_je_id: slice.orig_je_id.clone(),
                        liability_account: liab_acct.clone(),
                        expense_account: slice.expense_account.clone(),
                        amount: take,
                        dimensions: slice.dimensions.clone(),
                        cost_center: slice.cost_center.clone(),
                        wbs: slice.wbs.clone(),
                    });
                }
            }
            if !recorded.is_empty() {
                self.settled_by_je.insert(entry.id.clone(), recorded);
            }
            return (BTreeMap::new(), settled_pnl, settled_bs);
        }

        (BTreeMap::new(), Vec::new(), Vec::new())
    }
}

pub(super) fn allocate_cumulative_lines(
    bases: &[Decimal],
    cum_settled: Decimal,
    orig_grand: Decimal,
    ccy: bomcad_erp_core::Currency,
) -> Vec<Decimal> {
    if bases.is_empty() || cum_settled.is_zero() || orig_grand <= Decimal::ZERO {
        return vec![Decimal::ZERO; bases.len()];
    }
    if cum_settled == orig_grand {
        return bases.to_vec();
    }
    let total_base: Decimal = bases.iter().copied().sum();
    let target_total = crate::round_ccy(total_base * cum_settled / orig_grand, ccy);
    let mut rounded = Vec::with_capacity(bases.len());
    let mut errs = Vec::with_capacity(bases.len());
    for &b in bases {
        let exact = b * cum_settled / orig_grand;
        let r = crate::round_ccy(exact, ccy);
        rounded.push(r);
        errs.push(exact - r);
    }
    let step = Decimal::new(1, ccy.minor_units());
    let mut rem = target_total - rounded.iter().copied().sum::<Decimal>();
    while !rem.is_zero() {
        let delta = if rem > Decimal::ZERO { step } else { -step };
        let best = if rem > Decimal::ZERO {
            errs.iter()
                .enumerate()
                .max_by(|(ai, a), (bi, b)| a.cmp(b).then_with(|| bi.cmp(ai)))
                .map(|(i, _)| i)
        } else {
            errs.iter()
                .enumerate()
                .min_by(|(ai, a), (bi, b)| a.cmp(b).then_with(|| ai.cmp(bi)))
                .map(|(i, _)| i)
        };
        let Some(idx) = best else { break };
        rounded[idx] += delta;
        errs[idx] -= delta;
        rem -= delta;
    }
    rounded
}

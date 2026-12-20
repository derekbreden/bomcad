use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, ErpResult, EventFilter, EventStore, JournalEntry, JournalLine, accounts,
};
use bomcad_finance::{ChartOfAccounts, effective_ledger, is_year_end_closing_entry};
use rust_decimal::Decimal;

use crate::accounts::{AccountRole, BooksAccount};
use crate::reports::{BooksFinancialStatements, is_opening_journal, load_opening_journal_ids};
use crate::workspace::BooksWorkspace;

#[derive(Default)]
pub(super) struct InventoryCosts {
    pub opening: Decimal,
    pub purchases: Decimal,
    pub labor: Decimal,
    pub other: Decimal,
    pub direct: Decimal,
    pub ending: Decimal,
    /// Net period inventory-offsetting balances posted to P&L production/scrap variance
    /// accounts (`5100`, `5110`, `5120`) reported outside the Income Statement COGS section.
    pub variance_bridge: BTreeMap<AccountCode, Decimal>,
}

pub(super) fn rollforward(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &ChartOfAccounts,
    statements: &BooksFinancialStatements,
    entries: &[JournalEntry],
) -> ErpResult<InventoryCosts> {
    let income = &statements.income_statement;
    let role = |code: &AccountCode| catalog.get(code).map_or(AccountRole::Other, |a| a.role);
    let mut costs = InventoryCosts {
        ending: statements
            .balance_sheet
            .assets
            .iter()
            .filter(|(code, _)| role(code).is_inventory_like())
            .map(|(_, amount)| *amount)
            .sum(),
        ..Default::default()
    };

    let opening_ids = load_opening_journal_ids(ws)?;
    let mut initial_stock: BTreeSet<_> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            event_type: Some("stock.opened".into()),
            ..Default::default()
        })?
        .into_iter()
        .map(|event| event.id)
        .collect();
    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("stock".into()),
        event_type: Some("stock.received".into()),
        ..Default::default()
    })? {
        if ev
            .payload
            .get("movement_type")
            .and_then(|v| v.as_str())
            .is_some_and(|m| m.eq_ignore_ascii_case("opening_stock") || m == "OpeningStock")
        {
            initial_stock.insert(ev.id);
        }
    }
    let openings: BTreeSet<_> = entries
        .iter()
        .filter(|entry| {
            is_opening_journal(entry, &opening_ids)
                || entry.source_event_id.is_some_and(|id| initial_stock.contains(&id))
        })
        .map(|entry| entry.id.as_str())
        .collect();

    for entry in entries {
        if entry.posting_date > income.to || effective_ledger(entry) != "0L" {
            continue;
        }
        let opening = entry.posting_date < income.from
            || openings.contains(entry.id.as_str())
            || entry.reverses_entry_id.as_deref().is_some_and(|id| openings.contains(id));
        if !opening && is_year_end_closing_entry(entry, coa) {
            continue;
        }

        let mut stock = Postings::default();
        let mut settlement = Postings::default();
        let mut customers = Decimal::ZERO;
        let mut direct = Decimal::ZERO;
        let mut subcontract = Decimal::ZERO;
        let mut labor = Decimal::ZERO;
        let mut overhead = Decimal::ZERO;
        let mut suppliers = Decimal::ZERO;
        let mut variance_lines: Vec<(AccountCode, Decimal)> = Vec::new();
        for line in &entry.lines {
            let debit = line.functional_debit - line.functional_credit;
            let account = &line.account;
            let role = role(account);
            if role.is_inventory_like() {
                stock.add(line);
            } else if opening {
                continue;
            } else if income.account_sections.get(account).is_some_and(|s| s == "cogs") {
                if account.as_str() == accounts::SUBCONTRACT_COGS {
                    subcontract += debit;
                } else {
                    direct += debit;
                }
            } else if role == AccountRole::CostAbsorption {
                if account.as_str() == accounts::MACHINE_OVERHEAD_APPLIED {
                    overhead -= debit;
                } else {
                    labor -= debit;
                }
            } else if income.account_sections.get(account).is_some_and(|s| s == "variance")
                || role == AccountRole::Variance
            {
                if !debit.is_zero() {
                    variance_lines.push((account.clone(), debit));
                }
            } else if role.is_settlement_like() {
                settlement.add(line);
            } else if role.is_revenue_like()
                || matches!(role, AccountRole::Receivable | AccountRole::DeferredRevenue)
                || account.as_str() == accounts::TAX_PAYABLE
            {
                customers -= debit;
            } else if matches!(role, AccountRole::Payable | AccountRole::ReceiptClearing) {
                suppliers -= debit;
            }
        }
        if opening {
            costs.opening += stock.debits - stock.credits;
            continue;
        }

        // Separate customer collections and refunds from supplier payments
        // on the same bank or card account before matching stock receipts.
        settlement.match_offset(customers);
        suppliers += settlement.credits - settlement.debits;

        // A sale and its return already flow through closing stock. Only the
        // portion of each expense without an opposing stock line is direct.
        costs.direct += direct + stock.match_offset(-direct);
        costs.other += subcontract + stock.match_offset(-subcontract);
        costs.labor += stock.match_offset(labor);
        costs.other += stock.match_offset(overhead);
        costs.purchases += stock.match_offset(suppliers);
        for (acct, debit) in variance_lines {
            let bridged = -stock.match_offset(-debit);
            if !bridged.is_zero() {
                *costs.variance_bridge.entry(acct).or_insert(Decimal::ZERO) += bridged;
            }
        }
    }
    costs.variance_bridge.retain(|_, v| !v.is_zero());
    Ok(costs)
}

#[derive(Default)]
struct Postings {
    debits: Decimal,
    credits: Decimal,
}

impl Postings {
    fn add(&mut self, line: &JournalLine) {
        self.debits += line.functional_debit;
        self.credits += line.functional_credit;
    }

    // Match a credit against debits or a debit against credits in this
    // journal. Each side is consumed at most once, even on a split entry.
    fn match_offset(&mut self, credit: Decimal) -> Decimal {
        let matched = credit.clamp(-self.credits, self.debits);
        self.debits -= matched.max(Decimal::ZERO);
        self.credits += matched.min(Decimal::ZERO);
        matched
    }
}

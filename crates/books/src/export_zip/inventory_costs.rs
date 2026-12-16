use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{AccountCode, ErpResult, EventFilter, EventStore, JournalEntry, accounts};
use bomcad_finance::{ChartOfAccounts, effective_ledger, is_year_end_closing_entry};
use rust_decimal::Decimal;

use crate::accounts::{AccountRole, BooksAccount};
use crate::reports::{BooksFinancialStatements, is_opening_journal, load_opening_journal_ids};
use crate::vault::BooksWorkspace;

#[derive(Default)]
pub(super) struct InventoryCosts {
    pub opening: Decimal,
    pub purchases: Decimal,
    pub labor: Decimal,
    pub other: Decimal,
    pub direct: Decimal,
    pub ending: Decimal,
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
    let initial_stock: BTreeSet<_> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            event_type: Some("stock.opened".into()),
            ..Default::default()
        })?
        .into_iter()
        .map(|event| event.id)
        .collect();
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

        let mut stock = Decimal::ZERO;
        let mut direct = Decimal::ZERO;
        let mut subcontract = Decimal::ZERO;
        let mut labor = Decimal::ZERO;
        let mut overhead = Decimal::ZERO;
        let mut suppliers = Decimal::ZERO;
        for line in &entry.lines {
            let debit = line.functional_debit - line.functional_credit;
            let account = &line.account;
            let role = role(account);
            if role.is_inventory_like() {
                stock += debit;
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
            } else if role.is_settlement_like()
                || matches!(role, AccountRole::Payable | AccountRole::ReceiptClearing)
            {
                suppliers -= debit;
            }
        }
        if opening {
            costs.opening += stock;
            continue;
        }

        // A sale and its return already flow through closing stock. Only the
        // portion of each expense without an opposing stock line is direct.
        costs.direct += direct + match_stock(&mut stock, -direct);
        costs.other += subcontract + match_stock(&mut stock, -subcontract);
        costs.labor += match_stock(&mut stock, labor);
        costs.other += match_stock(&mut stock, overhead);
        costs.purchases += match_stock(&mut stock, suppliers);
    }
    Ok(costs)
}

// Match only within one journal. A credit reverses the corresponding debit,
// and any unmatched stock movement remains in the comparison with the GL.
fn match_stock(stock: &mut Decimal, offset: Decimal) -> Decimal {
    let amount = offset.clamp((*stock).min(Decimal::ZERO), (*stock).max(Decimal::ZERO));
    *stock -= amount;
    amount
}

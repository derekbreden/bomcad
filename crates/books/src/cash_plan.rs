use bomcad_erp_core::{ErpError, ErpResult};
use chrono::{Days, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{
    AccountRole, BooksWorkspace, list_customer_invoices, list_vendor_bills, load_accounts_catalog,
    register_delta, register_entries, reports::JournalHumanizer, require_active_account,
};

#[derive(Deserialize)]
pub(crate) struct Request {
    account: String,
    as_of: NaiveDate,
}

#[derive(Serialize)]
pub(crate) struct Schedule {
    as_of: NaiveDate,
    through: NaiveDate,
    currency: String,
    #[serde(with = "rust_decimal::serde::str")]
    opening: Decimal,
    entries: Vec<Movement>,
}

#[derive(Serialize)]
struct Movement {
    id: String,
    kind: Kind,
    label: String,
    reference: String,
    date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Posted,
    Invoice,
    Bill,
}

pub(crate) fn schedule(ws: &BooksWorkspace, request: Request) -> ErpResult<Schedule> {
    let as_of = request.as_of;
    let through = as_of
        .checked_add_days(Days::new(90))
        .ok_or_else(|| ErpError::Validation("Choose a date with 13 weeks ahead.".into()))?;
    let bank = require_active_account(&load_accounts_catalog(ws)?, &request.account)?;
    if bank.role != AccountRole::Bank {
        return Err(ErpError::Validation(
            "Choose a bank account to plan cash.".into(),
        ));
    }
    let mut entries = Vec::new();
    let mut opening = Decimal::ZERO;
    let names = JournalHumanizer::load(ws);
    for entry in register_entries(ws)? {
        if entry.posting_date > through {
            break;
        }
        let amount: Decimal = entry
            .lines
            .iter()
            .filter(|line| line.account == bank.code)
            .map(|line| register_delta(bank.account_type, line))
            .sum();
        if amount.is_zero() {
            continue;
        }
        if entry.posting_date <= as_of {
            opening += amount;
            continue;
        }
        let (_, description, payee) = names.humanize(&entry);
        entries.push(Movement {
            id: entry.id,
            kind: Kind::Posted,
            label: payee.unwrap_or(description),
            reference: entry.reference,
            date: entry.posting_date,
            amount,
        });
    }

    // A postdated settlement already appears on its bank date. Only the
    // remainder still open at the horizon belongs on the expected due date.
    for item in list_vendor_bills(ws, through)?.bills {
        if item.open_amount > Decimal::ZERO && item.due_date <= through {
            entries.push(Movement {
                id: item.internal_bill_id,
                kind: Kind::Bill,
                label: item.vendor_name,
                reference: item.bill_id,
                date: item.due_date.max(item.date),
                amount: -item.open_amount,
            });
        }
    }
    for item in list_customer_invoices(ws, through)?.invoices {
        if item.open_amount > Decimal::ZERO && item.due_date <= through {
            entries.push(Movement {
                id: item.invoice_id.clone(),
                kind: Kind::Invoice,
                label: item.customer_name,
                reference: item.invoice_id,
                date: item.due_date.max(item.date),
                amount: item.open_amount,
            });
        }
    }
    entries.sort_by_key(|m| (m.date, m.amount));
    Ok(Schedule {
        as_of,
        through,
        opening,
        currency: ws.currency().to_string(),
        entries,
    })
}

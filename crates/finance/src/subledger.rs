use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, InvoiceKind, JournalEntry,
    JournalLine, Permission, TaxInvoice,
};

use crate::gl::{date_to_utc, FinanceEngine, PostedJournal};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubledgerKind {
    Ap,
    Ar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgingBucket {
    Current,
    Days1To30,
    Days31To60,
    Days61To90,
    Days90Plus,
}

impl AgingBucket {
    pub fn from_days_past_due(days_past_due: i64) -> Self {
        if days_past_due <= 0 {
            Self::Current
        } else if days_past_due <= 30 {
            Self::Days1To30
        } else if days_past_due <= 60 {
            Self::Days31To60
        } else if days_past_due <= 90 {
            Self::Days61To90
        } else {
            Self::Days90Plus
        }
    }
}

/// Request to post a vendor payment settling all or part of an open AP invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApPaymentRequest {
    pub payment_id: String,
    pub company: CompanyCode,
    pub invoice_id: String,
    pub payment_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_account: Option<AccountCode>,
    pub reference: String,
}

/// Request to post a customer receipt settling all or part of an open AR invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArReceiptRequest {
    pub receipt_id: String,
    pub company: CompanyCode,
    pub invoice_id: String,
    pub receipt_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_account: Option<AccountCode>,
    pub reference: String,
}

/// Result of posting an AP or AR invoice to both Universal Journal and Subledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubledgerInvoicePosting {
    pub invoice_id: String,
    pub subledger: SubledgerKind,
    pub journal: PostedJournal,
    pub subledger_event_id: EventId,
    pub control_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_grand_total: Decimal,
}

/// Result of posting an AP payment or AR receipt with automatic Realized FX Gain/Loss (`6100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubledgerSettlementPosting {
    pub settlement_id: String,
    pub invoice_id: String,
    pub subledger: SubledgerKind,
    pub journal: PostedJournal,
    pub subledger_event_id: EventId,
    #[serde(with = "rust_decimal::serde::str")]
    pub settled_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub booked_functional_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_functional_amount: Decimal,
    /// Positive = realized FX gain (credit to `6100`); negative = realized FX loss (debit to `6100`).
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_fx_gain_loss: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_open_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_open_functional_amount: Decimal,
}

/// An unpaid (or partially paid) AP or AR subledger open item as of a reporting date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItem {
    pub subledger: SubledgerKind,
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub company: CompanyCode,
    pub counterparty_name: String,
    pub counterparty_tax_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    pub control_account: AccountCode,
    pub issue_date: NaiveDate,
    pub due_date: NaiveDate,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub booking_fx_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_functional_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_functional_amount: Decimal,
    pub days_past_due: i64,
    pub bucket: AgingBucket,
}

/// AP or AR Aging Report grouped into Current, 1–30, 31–60, 61–90, and 90+ days past due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgingReport {
    pub company: CompanyCode,
    pub subledger: SubledgerKind,
    pub as_of: NaiveDate,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub current: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub days_1_30: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub days_31_60: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub days_61_90: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub days_90_plus: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total: Decimal,
    pub items: Vec<OpenItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubledgerInvoicePayload {
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub kind: InvoiceKind,
    pub posting_date: NaiveDate,
    pub due_date: NaiveDate,
    pub counterparty_name: String,
    pub counterparty_tax_id: String,
    pub partner_company: Option<CompanyCode>,
    pub control_account: AccountCode,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub booking_fx_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_grand_total: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubledgerSettlementPayload {
    pub settlement_id: String,
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub settlement_date: NaiveDate,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub settlement_fx_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub booked_functional_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_functional_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_fx_gain_loss: Decimal,
}

fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(
        currency.minor_units(),
        RoundingStrategy::MidpointNearestEven,
    )
}

fn validate_invoice(invoice: &TaxInvoice, functional_currency: Currency) -> ErpResult<()> {
    if invoice.invoice_id.trim().is_empty() {
        return Err(ErpError::Validation("invoice_id must not be empty".into()));
    }
    if invoice.fx_rate_to_functional <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "invoice fx_rate_to_functional must be positive".into(),
        ));
    }
    if invoice.currency == functional_currency && invoice.fx_rate_to_functional != Decimal::ONE {
        return Err(ErpError::Validation(format!(
            "fx_rate_to_functional must be 1 when invoice currency equals functional currency ({})",
            functional_currency
        )));
    }
    if invoice.subtotal < Decimal::ZERO
        || invoice.tax_total < Decimal::ZERO
        || invoice.withholding_total < Decimal::ZERO
        || invoice.grand_total <= Decimal::ZERO
    {
        return Err(ErpError::Validation(format!(
            "invoice '{}' must have non-negative amounts and positive grand_total",
            invoice.invoice_id
        )));
    }
    let expected_grand = invoice.subtotal + invoice.tax_total - invoice.withholding_total;
    if expected_grand != invoice.grand_total {
        return Err(ErpError::Validation(format!(
            "invoice '{}' grand_total ({}) != subtotal ({}) + tax ({}) - withholding ({})",
            invoice.invoice_id,
            invoice.grand_total,
            invoice.subtotal,
            invoice.tax_total,
            invoice.withholding_total
        )));
    }
    Ok(())
}

/// Converts `(subtotal, tax, withholding, grand_total)` into functional currency so that
/// `fn_subtotal + fn_tax == fn_grand + fn_wht` holds to exact `Decimal` zero without 1-cent drift.
fn functional_invoice_amounts(
    invoice: &TaxInvoice,
    functional_currency: Currency,
) -> (Decimal, Decimal, Decimal, Decimal) {
    if invoice.currency == functional_currency {
        return (
            invoice.subtotal,
            invoice.tax_total,
            invoice.withholding_total,
            invoice.grand_total,
        );
    }
    let rate = invoice.fx_rate_to_functional;
    let fn_grand = round_ccy(invoice.grand_total * rate, functional_currency);
    let mut fn_tax = round_ccy(invoice.tax_total * rate, functional_currency);
    let fn_wht = round_ccy(invoice.withholding_total * rate, functional_currency);
    let mut fn_subtotal = fn_grand + fn_wht - fn_tax;
    if fn_subtotal < Decimal::ZERO {
        // Only possible if subtotal was zero and rounding pushed fn_tax above fn_grand + fn_wht.
        fn_tax = fn_grand + fn_wht;
        fn_subtotal = Decimal::ZERO;
    }
    (fn_subtotal, fn_tax, fn_wht, fn_grand)
}

fn make_line(
    account: AccountCode,
    is_debit: bool,
    tx_amount: Decimal,
    tx_currency: Currency,
    fn_amount: Decimal,
    fn_currency: Currency,
    memo: String,
) -> JournalLine {
    if is_debit {
        JournalLine {
            account,
            debit: tx_amount,
            credit: Decimal::ZERO,
            currency: tx_currency,
            functional_debit: fn_amount,
            functional_credit: Decimal::ZERO,
            functional_currency: fn_currency,
            cost_center: None,
            wbs: None,
            partner_company: None,
            part_id: None,
            lot_id: None,
            memo,
        }
    } else {
        JournalLine {
            account,
            debit: Decimal::ZERO,
            credit: tx_amount,
            currency: tx_currency,
            functional_debit: Decimal::ZERO,
            functional_credit: fn_amount,
            functional_currency: fn_currency,
            cost_center: None,
            wbs: None,
            partner_company: None,
            part_id: None,
            lot_id: None,
            memo,
        }
    }
}

impl FinanceEngine {
    /// Posts a Vendor Invoice (`TaxInvoice`) to the AP subledger and Universal Journal.
    ///
    /// - Uses `2300` (`INTERCOMPANY_PAYABLE`) for intercompany invoices and `2100` (`ACCOUNTS_PAYABLE`) otherwise.
    /// - Debits `offset_account` (defaults to `5050` for intercompany, `2110` GR/IR Clearing otherwise)
    ///   plus `1410` (`INPUT_VAT_RECEIVABLE`) when `tax_total > 0`, and credits `2220` (`WITHHOLDING_TAX_PAYABLE`)
    ///   when `withholding_total > 0`.
    pub fn post_ap_invoice(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        offset_account: Option<AccountCode>,
    ) -> ErpResult<SubledgerInvoicePosting> {
        Authorizer::check(actor, Permission::PostInvoice, &invoice.company, None)?;
        validate_invoice(invoice, functional_currency)?;

        let is_ic =
            invoice.kind == InvoiceKind::Intercompany || invoice.partner_company.is_some();
        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;

        let payable_account = AccountCode::from(if is_ic {
            accounts::INTERCOMPANY_PAYABLE
        } else {
            accounts::ACCOUNTS_PAYABLE
        });
        let debit_account = offset_account.unwrap_or_else(|| {
            AccountCode::from(if is_ic {
                accounts::INTERCOMPANY_COGS
            } else {
                accounts::GR_IR_CLEARING
            })
        });

        let (fn_sub, fn_tax, fn_wht, fn_grand) =
            functional_invoice_amounts(invoice, functional_currency);
        let posting_date = invoice.issue_datetime.date_naive();

        let mut lines = Vec::new();
        if invoice.subtotal > Decimal::ZERO || fn_sub > Decimal::ZERO {
            lines.push(
                make_line(
                    debit_account,
                    !is_credit_note,
                    invoice.subtotal,
                    invoice.currency,
                    fn_sub,
                    functional_currency,
                    format!(
                        "AP Invoice {} from {}",
                        invoice.invoice_id, invoice.seller.legal_name
                    ),
                )
                .with_wbs(invoice.wbs_id.clone())
                .with_partner(invoice.partner_company.clone()),
            );
        }
        if invoice.tax_total > Decimal::ZERO || fn_tax > Decimal::ZERO {
            lines.push(
                make_line(
                    AccountCode::from(accounts::INPUT_VAT_RECEIVABLE),
                    !is_credit_note,
                    invoice.tax_total,
                    invoice.currency,
                    fn_tax,
                    functional_currency,
                    format!("Input VAT on AP Invoice {}", invoice.invoice_id),
                )
                .with_wbs(invoice.wbs_id.clone()),
            );
        }
        if invoice.withholding_total > Decimal::ZERO || fn_wht > Decimal::ZERO {
            lines.push(make_line(
                AccountCode::from(accounts::WITHHOLDING_TAX_PAYABLE),
                is_credit_note,
                invoice.withholding_total,
                invoice.currency,
                fn_wht,
                functional_currency,
                format!("Withholding tax on AP Invoice {}", invoice.invoice_id),
            ));
        }
        lines.push(
            make_line(
                payable_account.clone(),
                is_credit_note,
                invoice.grand_total,
                invoice.currency,
                fn_grand,
                functional_currency,
                format!(
                    "AP Payable {} - {}",
                    invoice.invoice_id, invoice.seller.legal_name
                ),
            )
            .with_wbs(invoice.wbs_id.clone())
            .with_partner(invoice.partner_company.clone()),
        );

        let je_id = format!("AP-INV-{}", invoice.invoice_id);
        let entry = JournalEntry {
            id: je_id.clone(),
            company: invoice.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: invoice.invoice_id.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let sub_payload = SubledgerInvoicePayload {
            invoice_id: invoice.invoice_id.clone(),
            journal_entry_id: je_id,
            kind: invoice.kind,
            posting_date,
            due_date: invoice.due_date,
            counterparty_name: invoice.seller.legal_name.clone(),
            counterparty_tax_id: invoice.seller.tax_id.clone(),
            partner_company: invoice.partner_company.clone(),
            control_account: payable_account.clone(),
            currency: invoice.currency,
            functional_currency,
            booking_fx_rate: invoice.fx_rate_to_functional,
            grand_total: invoice.grand_total,
            functional_grand_total: fn_grand,
        };
        let sub_ev = EventEnvelope::new(
            invoice.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ap",
            &invoice.invoice_id,
            "ap.invoice_posted",
            serde_json::to_value(&sub_payload)?,
        )
        .with_occurred_at(date_to_utc(posting_date));
        let sub_ev_id = sub_ev.id;

        let journal = self.post_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok(SubledgerInvoicePosting {
            invoice_id: invoice.invoice_id.clone(),
            subledger: SubledgerKind::Ap,
            journal,
            subledger_event_id: sub_ev_id,
            control_account: payable_account,
            functional_grand_total: fn_grand,
        })
    }

    /// Posts a Vendor Payment against an open AP invoice, automatically booking Realized FX
    /// Gain/Loss (`6100`) whenever the settlement FX rate differs from the invoice booking rate.
    pub fn post_ap_payment(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        payment: &ApPaymentRequest,
    ) -> ErpResult<SubledgerSettlementPosting> {
        Authorizer::check(actor, Permission::PostJournal, &payment.company, None)?;
        if payment.payment_id.trim().is_empty() {
            return Err(ErpError::Validation("payment_id must not be empty".into()));
        }
        if payment.amount <= Decimal::ZERO {
            return Err(ErpError::Validation("payment amount must be positive".into()));
        }
        if payment.fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "payment fx_rate_to_functional must be positive".into(),
            ));
        }

        let open_items = self.open_ap_items(store, &payment.company, payment.payment_date)?;
        let item = open_items
            .into_iter()
            .find(|i| i.invoice_id == payment.invoice_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open AP invoice '{}' not found for company '{}' on {}",
                    payment.invoice_id, payment.company, payment.payment_date
                ))
            })?;

        if payment.currency != item.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: item.currency,
                actual: payment.currency,
            });
        }
        if payment.currency == item.functional_currency
            && payment.fx_rate_to_functional != Decimal::ONE
        {
            return Err(ErpError::Validation(format!(
                "fx_rate_to_functional must be 1 when paying in functional currency ({})",
                item.functional_currency
            )));
        }
        if payment.amount > item.open_amount {
            return Err(ErpError::Validation(format!(
                "payment amount ({}) exceeds open AP balance ({}) on invoice '{}'",
                payment.amount, item.open_amount, item.invoice_id
            )));
        }

        let fn_ccy = item.functional_currency;
        let booked_fn = if payment.amount == item.open_amount {
            item.open_functional_amount
        } else {
            round_ccy(payment.amount * item.booking_fx_rate, fn_ccy)
                .min(item.open_functional_amount)
        };
        let cash_fn = if payment.currency == fn_ccy {
            payment.amount
        } else {
            round_ccy(payment.amount * payment.fx_rate_to_functional, fn_ccy)
        };

        // Paying a liability: if cash_fn < booked_fn => Gain (+); if cash_fn > booked_fn => Loss (-).
        let realized_fx_gain_loss = booked_fn - cash_fn;

        let cash_account = payment
            .cash_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::CASH));

        let mut lines = vec![
            make_line(
                item.control_account.clone(),
                true,
                payment.amount,
                payment.currency,
                booked_fn,
                fn_ccy,
                format!("AP Payment {} settling {}", payment.payment_id, item.invoice_id),
            )
            .with_partner(item.partner_company.clone()),
            make_line(
                cash_account,
                false,
                payment.amount,
                payment.currency,
                cash_fn,
                fn_ccy,
                format!("Cash disbursement {} for {}", payment.payment_id, item.invoice_id),
            ),
        ];

        if realized_fx_gain_loss > Decimal::ZERO {
            // FX Gain -> Credit 6100 (zero in foreign tx currency; functional currency gain).
            lines.push(make_line(
                AccountCode::from(accounts::FX_REALIZED_GAIN_LOSS),
                false,
                Decimal::ZERO,
                payment.currency,
                realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX gain on AP payment {}", payment.payment_id),
            ));
        } else if realized_fx_gain_loss < Decimal::ZERO {
            // FX Loss -> Debit 6100.
            lines.push(make_line(
                AccountCode::from(accounts::FX_REALIZED_GAIN_LOSS),
                true,
                Decimal::ZERO,
                payment.currency,
                -realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX loss on AP payment {}", payment.payment_id),
            ));
        }

        let je_id = format!("AP-PAY-{}", payment.payment_id);
        let entry = JournalEntry {
            id: je_id.clone(),
            company: payment.company.clone(),
            posting_date: payment.payment_date,
            document_date: payment.payment_date,
            period: FiscalPeriod::from_date(payment.payment_date),
            reference: payment.reference.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let sub_payload = SubledgerSettlementPayload {
            settlement_id: payment.payment_id.clone(),
            invoice_id: payment.invoice_id.clone(),
            journal_entry_id: je_id,
            settlement_date: payment.payment_date,
            currency: payment.currency,
            functional_currency: fn_ccy,
            amount: payment.amount,
            settlement_fx_rate: payment.fx_rate_to_functional,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
        };
        let sub_ev = EventEnvelope::new(
            payment.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ap",
            &payment.invoice_id,
            "ap.payment_posted",
            serde_json::to_value(&sub_payload)?,
        )
        .with_occurred_at(date_to_utc(payment.payment_date));
        let sub_ev_id = sub_ev.id;

        let journal = self.post_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok(SubledgerSettlementPosting {
            settlement_id: payment.payment_id.clone(),
            invoice_id: payment.invoice_id.clone(),
            subledger: SubledgerKind::Ap,
            journal,
            subledger_event_id: sub_ev_id,
            settled_amount: payment.amount,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
            remaining_open_amount: item.open_amount - payment.amount,
            remaining_open_functional_amount: item.open_functional_amount - booked_fn,
        })
    }

    /// Posts a Customer Invoice (`TaxInvoice`) to the AR subledger and Universal Journal.
    ///
    /// - Uses `1250` (`INTERCOMPANY_RECEIVABLE`) for intercompany invoices and `1200` (`ACCOUNTS_RECEIVABLE`) otherwise.
    /// - Credits `revenue_account` (defaults to `4050` for intercompany, `4100` for WBS ETO invoices,
    ///   or `4000` `PRODUCT_REVENUE` otherwise) plus `2200` (`TAX_PAYABLE`) when `tax_total > 0`.
    pub fn post_ar_invoice(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        revenue_account: Option<AccountCode>,
    ) -> ErpResult<SubledgerInvoicePosting> {
        Authorizer::check(actor, Permission::PostInvoice, &invoice.company, None)?;
        validate_invoice(invoice, functional_currency)?;

        let is_ic =
            invoice.kind == InvoiceKind::Intercompany || invoice.partner_company.is_some();
        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;

        let receivable_account = AccountCode::from(if is_ic {
            accounts::INTERCOMPANY_RECEIVABLE
        } else {
            accounts::ACCOUNTS_RECEIVABLE
        });
        let credit_revenue_account = revenue_account.unwrap_or_else(|| {
            AccountCode::from(if is_ic {
                accounts::INTERCOMPANY_REVENUE
            } else if invoice.wbs_id.is_some() {
                accounts::ETO_PROJECT_REVENUE
            } else {
                accounts::PRODUCT_REVENUE
            })
        });

        let (fn_sub, fn_tax, fn_wht, fn_grand) =
            functional_invoice_amounts(invoice, functional_currency);
        let posting_date = invoice.issue_datetime.date_naive();

        let mut lines = Vec::new();
        lines.push(
            make_line(
                receivable_account.clone(),
                !is_credit_note,
                invoice.grand_total,
                invoice.currency,
                fn_grand,
                functional_currency,
                format!(
                    "AR Receivable {} - {}",
                    invoice.invoice_id, invoice.buyer.legal_name
                ),
            )
            .with_wbs(invoice.wbs_id.clone())
            .with_partner(invoice.partner_company.clone()),
        );
        if invoice.withholding_total > Decimal::ZERO || fn_wht > Decimal::ZERO {
            lines.push(make_line(
                AccountCode::from(accounts::INPUT_VAT_RECEIVABLE),
                !is_credit_note,
                invoice.withholding_total,
                invoice.currency,
                fn_wht,
                functional_currency,
                format!("Customer tax withheld on AR Invoice {}", invoice.invoice_id),
            ));
        }
        if invoice.subtotal > Decimal::ZERO || fn_sub > Decimal::ZERO {
            lines.push(
                make_line(
                    credit_revenue_account,
                    is_credit_note,
                    invoice.subtotal,
                    invoice.currency,
                    fn_sub,
                    functional_currency,
                    format!(
                        "AR Revenue {} to {}",
                        invoice.invoice_id, invoice.buyer.legal_name
                    ),
                )
                .with_wbs(invoice.wbs_id.clone())
                .with_partner(invoice.partner_company.clone()),
            );
        }
        if invoice.tax_total > Decimal::ZERO || fn_tax > Decimal::ZERO {
            lines.push(make_line(
                AccountCode::from(accounts::TAX_PAYABLE),
                is_credit_note,
                invoice.tax_total,
                invoice.currency,
                fn_tax,
                functional_currency,
                format!("Output tax on AR Invoice {}", invoice.invoice_id),
            ));
        }

        let je_id = format!("AR-INV-{}", invoice.invoice_id);
        let entry = JournalEntry {
            id: je_id.clone(),
            company: invoice.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: invoice.invoice_id.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let sub_payload = SubledgerInvoicePayload {
            invoice_id: invoice.invoice_id.clone(),
            journal_entry_id: je_id,
            kind: invoice.kind,
            posting_date,
            due_date: invoice.due_date,
            counterparty_name: invoice.buyer.legal_name.clone(),
            counterparty_tax_id: invoice.buyer.tax_id.clone(),
            partner_company: invoice.partner_company.clone(),
            control_account: receivable_account.clone(),
            currency: invoice.currency,
            functional_currency,
            booking_fx_rate: invoice.fx_rate_to_functional,
            grand_total: invoice.grand_total,
            functional_grand_total: fn_grand,
        };
        let sub_ev = EventEnvelope::new(
            invoice.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ar",
            &invoice.invoice_id,
            "ar.invoice_posted",
            serde_json::to_value(&sub_payload)?,
        )
        .with_occurred_at(date_to_utc(posting_date));
        let sub_ev_id = sub_ev.id;

        let journal = self.post_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok(SubledgerInvoicePosting {
            invoice_id: invoice.invoice_id.clone(),
            subledger: SubledgerKind::Ar,
            journal,
            subledger_event_id: sub_ev_id,
            control_account: receivable_account,
            functional_grand_total: fn_grand,
        })
    }

    /// Posts a Customer Receipt against an open AR invoice, automatically booking Realized FX
    /// Gain/Loss (`6100`) whenever the receipt FX rate differs from the invoice booking rate.
    pub fn post_ar_receipt(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        receipt: &ArReceiptRequest,
    ) -> ErpResult<SubledgerSettlementPosting> {
        Authorizer::check(actor, Permission::PostJournal, &receipt.company, None)?;
        if receipt.receipt_id.trim().is_empty() {
            return Err(ErpError::Validation("receipt_id must not be empty".into()));
        }
        if receipt.amount <= Decimal::ZERO {
            return Err(ErpError::Validation("receipt amount must be positive".into()));
        }
        if receipt.fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "receipt fx_rate_to_functional must be positive".into(),
            ));
        }

        let open_items = self.open_ar_items(store, &receipt.company, receipt.receipt_date)?;
        let item = open_items
            .into_iter()
            .find(|i| i.invoice_id == receipt.invoice_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open AR invoice '{}' not found for company '{}' on {}",
                    receipt.invoice_id, receipt.company, receipt.receipt_date
                ))
            })?;

        if receipt.currency != item.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: item.currency,
                actual: receipt.currency,
            });
        }
        if receipt.currency == item.functional_currency
            && receipt.fx_rate_to_functional != Decimal::ONE
        {
            return Err(ErpError::Validation(format!(
                "fx_rate_to_functional must be 1 when receiving in functional currency ({})",
                item.functional_currency
            )));
        }
        if receipt.amount > item.open_amount {
            return Err(ErpError::Validation(format!(
                "receipt amount ({}) exceeds open AR balance ({}) on invoice '{}'",
                receipt.amount, item.open_amount, item.invoice_id
            )));
        }

        let fn_ccy = item.functional_currency;
        let booked_fn = if receipt.amount == item.open_amount {
            item.open_functional_amount
        } else {
            round_ccy(receipt.amount * item.booking_fx_rate, fn_ccy)
                .min(item.open_functional_amount)
        };
        let cash_fn = if receipt.currency == fn_ccy {
            receipt.amount
        } else {
            round_ccy(receipt.amount * receipt.fx_rate_to_functional, fn_ccy)
        };

        // Collecting a receivable: if cash_fn > booked_fn => Gain (+); if cash_fn < booked_fn => Loss (-).
        let realized_fx_gain_loss = cash_fn - booked_fn;

        let cash_account = receipt
            .cash_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::CASH));

        let mut lines = vec![
            make_line(
                cash_account,
                true,
                receipt.amount,
                receipt.currency,
                cash_fn,
                fn_ccy,
                format!("Cash receipt {} for {}", receipt.receipt_id, item.invoice_id),
            ),
            make_line(
                item.control_account.clone(),
                false,
                receipt.amount,
                receipt.currency,
                booked_fn,
                fn_ccy,
                format!("AR Receipt {} settling {}", receipt.receipt_id, item.invoice_id),
            )
            .with_partner(item.partner_company.clone()),
        ];

        if realized_fx_gain_loss > Decimal::ZERO {
            lines.push(make_line(
                AccountCode::from(accounts::FX_REALIZED_GAIN_LOSS),
                false,
                Decimal::ZERO,
                receipt.currency,
                realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX gain on AR receipt {}", receipt.receipt_id),
            ));
        } else if realized_fx_gain_loss < Decimal::ZERO {
            lines.push(make_line(
                AccountCode::from(accounts::FX_REALIZED_GAIN_LOSS),
                true,
                Decimal::ZERO,
                receipt.currency,
                -realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX loss on AR receipt {}", receipt.receipt_id),
            ));
        }

        let je_id = format!("AR-REC-{}", receipt.receipt_id);
        let entry = JournalEntry {
            id: je_id.clone(),
            company: receipt.company.clone(),
            posting_date: receipt.receipt_date,
            document_date: receipt.receipt_date,
            period: FiscalPeriod::from_date(receipt.receipt_date),
            reference: receipt.reference.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let sub_payload = SubledgerSettlementPayload {
            settlement_id: receipt.receipt_id.clone(),
            invoice_id: receipt.invoice_id.clone(),
            journal_entry_id: je_id,
            settlement_date: receipt.receipt_date,
            currency: receipt.currency,
            functional_currency: fn_ccy,
            amount: receipt.amount,
            settlement_fx_rate: receipt.fx_rate_to_functional,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
        };
        let sub_ev = EventEnvelope::new(
            receipt.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ar",
            &receipt.invoice_id,
            "ar.receipt_posted",
            serde_json::to_value(&sub_payload)?,
        )
        .with_occurred_at(date_to_utc(receipt.receipt_date));
        let sub_ev_id = sub_ev.id;

        let journal = self.post_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok(SubledgerSettlementPosting {
            settlement_id: receipt.receipt_id.clone(),
            invoice_id: receipt.invoice_id.clone(),
            subledger: SubledgerKind::Ar,
            journal,
            subledger_event_id: sub_ev_id,
            settled_amount: receipt.amount,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
            remaining_open_amount: item.open_amount - receipt.amount,
            remaining_open_functional_amount: item.open_functional_amount - booked_fn,
        })
    }

    /// Lists all open (unpaid / partially paid) AP vendor invoices as of `as_of`.
    pub fn open_ap_items(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<Vec<OpenItem>> {
        self.compute_open_items(store, company, SubledgerKind::Ap, as_of)
    }

    /// Lists all open (unpaid / partially paid) AR customer invoices as of `as_of`.
    pub fn open_ar_items(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<Vec<OpenItem>> {
        self.compute_open_items(store, company, SubledgerKind::Ar, as_of)
    }

    /// Generates an AP Aging Report (Current, 1-30, 31-60, 61-90, 90+ days) as of `as_of`.
    pub fn ap_aging_report(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<AgingReport> {
        self.build_aging_report(store, company, SubledgerKind::Ap, as_of)
    }

    /// Generates an AR Aging Report (Current, 1-30, 31-60, 61-90, 90+ days) as of `as_of`.
    pub fn ar_aging_report(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<AgingReport> {
        self.build_aging_report(store, company, SubledgerKind::Ar, as_of)
    }

    fn compute_open_items(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        as_of: NaiveDate,
    ) -> ErpResult<Vec<OpenItem>> {
        let (agg_type, inv_event, settle_event) = match kind {
            SubledgerKind::Ap => ("ap", "ap.invoice_posted", "ap.payment_posted"),
            SubledgerKind::Ar => ("ar", "ar.invoice_posted", "ar.receipt_posted"),
        };

        let reversed_jes = self.reversed_entry_ids_as_of(store, company, as_of)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(agg_type.to_string()),
            ..Default::default()
        })?;

        let mut invoices: BTreeMap<String, SubledgerInvoicePayload> = BTreeMap::new();
        let mut settlements: BTreeMap<String, Vec<SubledgerSettlementPayload>> = BTreeMap::new();

        for ev in events {
            if ev.event_type == inv_event {
                let p: SubledgerInvoicePayload = serde_json::from_value(ev.payload)?;
                if p.posting_date <= as_of
                    && p.kind != InvoiceKind::CreditNote
                    && !reversed_jes.contains(&p.journal_entry_id)
                {
                    invoices.insert(p.invoice_id.clone(), p);
                }
            } else if ev.event_type == settle_event {
                let p: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if p.settlement_date <= as_of && !reversed_jes.contains(&p.journal_entry_id) {
                    settlements.entry(p.invoice_id.clone()).or_default().push(p);
                }
            }
        }

        let mut open = Vec::new();
        for (inv_id, inv) in invoices {
            let mut open_amt = inv.grand_total;
            let mut open_fn = inv.functional_grand_total;
            if let Some(list) = settlements.get(&inv_id) {
                for s in list {
                    open_amt -= s.amount;
                    open_fn -= s.booked_functional_amount;
                }
            }
            if open_amt > Decimal::ZERO {
                let days_past_due = (as_of - inv.due_date).num_days().max(0);
                open.push(OpenItem {
                    subledger: kind,
                    invoice_id: inv.invoice_id,
                    journal_entry_id: inv.journal_entry_id,
                    company: company.clone(),
                    counterparty_name: inv.counterparty_name,
                    counterparty_tax_id: inv.counterparty_tax_id,
                    partner_company: inv.partner_company,
                    control_account: inv.control_account,
                    issue_date: inv.posting_date,
                    due_date: inv.due_date,
                    currency: inv.currency,
                    functional_currency: inv.functional_currency,
                    booking_fx_rate: inv.booking_fx_rate,
                    original_amount: inv.grand_total,
                    original_functional_amount: inv.functional_grand_total,
                    open_amount: open_amt,
                    open_functional_amount: open_fn,
                    days_past_due,
                    bucket: AgingBucket::from_days_past_due(days_past_due),
                });
            }
        }

        open.sort_by(|a, b| a.due_date.cmp(&b.due_date).then(a.invoice_id.cmp(&b.invoice_id)));
        Ok(open)
    }

    fn build_aging_report(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        as_of: NaiveDate,
    ) -> ErpResult<AgingReport> {
        let items = self.compute_open_items(store, company, kind, as_of)?;
        let functional_currency = items
            .first()
            .map(|i| i.functional_currency)
            .unwrap_or(Currency::USD);

        let mut current = Decimal::ZERO;
        let mut days_1_30 = Decimal::ZERO;
        let mut days_31_60 = Decimal::ZERO;
        let mut days_61_90 = Decimal::ZERO;
        let mut days_90_plus = Decimal::ZERO;

        for item in &items {
            match item.bucket {
                AgingBucket::Current => current += item.open_functional_amount,
                AgingBucket::Days1To30 => days_1_30 += item.open_functional_amount,
                AgingBucket::Days31To60 => days_31_60 += item.open_functional_amount,
                AgingBucket::Days61To90 => days_61_90 += item.open_functional_amount,
                AgingBucket::Days90Plus => days_90_plus += item.open_functional_amount,
            }
        }
        let total = current + days_1_30 + days_31_60 + days_61_90 + days_90_plus;

        Ok(AgingReport {
            company: company.clone(),
            subledger: kind,
            as_of,
            functional_currency,
            current,
            days_1_30,
            days_31_60,
            days_61_90,
            days_90_plus,
            total,
            items,
        })
    }
}

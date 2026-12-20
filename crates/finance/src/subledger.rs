use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, Currency, DimensionTags, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, InvoiceKind,
    JournalEntry, JournalLine, LotId, PartId, Permission, TaxInvoice, VendorId,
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

/// Explicit GL distribution line for multi-line AP bills (expenses, assets, GR/IR, PPV,
/// rebates) and multi-line AR invoices (per-line revenue accounts, grain settlement deductions,
/// and per-line [`DimensionTags`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubledgerDistributionLine {
    pub account: AccountCode,
    /// `true` = debit on a standard document (`false` = credit); flipped automatically on Credit Notes.
    pub is_debit: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    /// Optional explicit functional-currency amount overriding `amount * fx_rate_to_functional`
    /// (used for historical-rate GR/IR clearing and zero-tx-amount realized FX variance lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_amount: Option<Decimal>,
}

/// Request to refund an unapplied AR credit note directly in cash (`Dr 1200 / Cr cash_account`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArCreditRefundRequest {
    pub refund_id: String,
    pub company: CompanyCode,
    pub credit_note_id: String,
    pub refund_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_account: Option<AccountCode>,
    pub reference: String,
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

/// The number printed by the supplier stays distinct from the key used for settlement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchedPurchase {
    pub vendor_id: VendorId,
    pub invoice_number: String,
    pub po_id: String,
    pub due_date: Option<NaiveDate>,
}

impl MatchedPurchase {
    /// Lengths keep separators inside company and vendor codes unambiguous.
    pub fn bill_id(&self, company: &CompanyCode) -> String {
        let vendor = self.vendor_id.as_str().trim();
        format!(
            "matched/{}/{company}/{}/{vendor}/{}",
            company.as_str().len(),
            vendor.len(),
            self.invoice_number.trim()
        )
    }
}

/// An unpaid (or partially paid) AP or AR subledger open item as of a reporting date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItem {
    pub subledger: SubledgerKind,
    pub invoice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase: Option<MatchedPurchase>,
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

/// How an invoice or credit balance changed, in the currency of the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceivableAction {
    Payment,
    Credit,
    AppliedTo,
    Refund,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivableActivity {
    pub kind: ReceivableAction,
    pub date: NaiveDate,
    pub reference: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

#[derive(Default)]
pub struct Receivables {
    pub items: Vec<OpenItem>,
    pub activity: BTreeMap<String, Vec<ReceivableActivity>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubledgerInvoicePayload {
    pub invoice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase: Option<MatchedPurchase>,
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
    /// Unreversed FX revaluation balance delta reclassified out of `6110` on settlement.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub revaluation_delta_cleared: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CreditNoteAppliedPayload {
    pub application_id: String,
    pub credit_note_id: String,
    pub target_invoice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub apply_date: NaiveDate,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_amount: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub target_functional_amount: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_note_functional_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub revaluation_delta_cleared: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub credit_note_revaluation_delta_cleared: Decimal,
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
    let gross = invoice
        .subtotal
        .checked_add(invoice.tax_total)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "invoice '{}' subtotal + tax_total numeric overflow",
                invoice.invoice_id
            ))
        })?;
    let expected_grand = gross.checked_sub(invoice.withholding_total).ok_or_else(|| {
        ErpError::Validation(format!(
            "invoice '{}' grand_total calculation numeric overflow",
            invoice.invoice_id
        ))
    })?;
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
) -> ErpResult<(Decimal, Decimal, Decimal, Decimal)> {
    if invoice.currency == functional_currency {
        return Ok((
            invoice.subtotal,
            invoice.tax_total,
            invoice.withholding_total,
            invoice.grand_total,
        ));
    }
    let rate = invoice.fx_rate_to_functional;
    let fn_grand = round_ccy(
        invoice.grand_total.checked_mul(rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "invoice '{}' grand_total FX conversion numeric overflow",
                invoice.invoice_id
            ))
        })?,
        functional_currency,
    );
    let mut fn_tax = round_ccy(
        invoice.tax_total.checked_mul(rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "invoice '{}' tax_total FX conversion numeric overflow",
                invoice.invoice_id
            ))
        })?,
        functional_currency,
    );
    let fn_wht = round_ccy(
        invoice.withholding_total.checked_mul(rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "invoice '{}' withholding_total FX conversion numeric overflow",
                invoice.invoice_id
            ))
        })?,
        functional_currency,
    );
    let fn_grand_plus_wht = fn_grand.checked_add(fn_wht).ok_or_else(|| {
        ErpError::Validation(format!(
            "invoice '{}' functional grand_total + withholding numeric overflow",
            invoice.invoice_id
        ))
    })?;
    let mut fn_subtotal = fn_grand_plus_wht.checked_sub(fn_tax).ok_or_else(|| {
        ErpError::Validation(format!(
            "invoice '{}' functional subtotal calculation numeric overflow",
            invoice.invoice_id
        ))
    })?;
    if fn_subtotal < Decimal::ZERO {
        // Only possible if subtotal was zero and rounding pushed fn_tax above fn_grand + fn_wht.
        fn_tax = fn_grand_plus_wht;
        fn_subtotal = Decimal::ZERO;
    }
    Ok((fn_subtotal, fn_tax, fn_wht, fn_grand))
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
            dimensions: None,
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
            dimensions: None,
            memo,
        }
    }
}

/// Read both streams before checking balances. A cash settlement consumes a journal ID,
/// while a credit application spends the available balance on a second document.
struct SettlementVersions<'a>([(&'a str, &'a str, u64); 2]);

impl<'a> SettlementVersions<'a> {
    fn read(
        store: &dyn EventStore,
        document: (&'a str, &'a str),
        source: (&'a str, &'a str),
    ) -> ErpResult<Self> {
        let version = |(kind, id): (&'a str, &'a str)| -> ErpResult<_> {
            let events = store.query(&EventFilter {
                aggregate_type: Some(kind.into()),
                aggregate_id: Some(id.into()),
                ..Default::default()
            })?;
            Ok((kind, id, events.len() as u64))
        };
        Ok(Self([version(document)?, version(source)?]))
    }

    fn commit(
        self,
        engine: &FinanceEngine,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        settlement: EventEnvelope,
    ) -> ErpResult<PostedJournal> {
        let (journal, events) =
            engine.prepare_journal_checked(store, actor, entry, vec![settlement])?;
        self.append(store, &events)?;
        Ok(journal)
    }

    fn append(self, store: &dyn EventStore, events: &[EventEnvelope]) -> ErpResult<()> {
        store.append_expected_all(&self.0, events)?;
        Ok(())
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
        let (posting, batch) =
            self.prepare_ap_invoice(store, actor, invoice, functional_currency, offset_account)?;
        store.append(&batch)?;
        Ok(posting)
    }

    /// Prepares the AP and journal events for a caller that commits them with its bill record.
    pub fn prepare_ap_invoice(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        offset_account: Option<AccountCode>,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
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
            functional_invoice_amounts(invoice, functional_currency)?;
        let posting_date = invoice.issue_datetime.date_naive();

        let mut lines = Vec::new();
        if invoice.subtotal > Decimal::ZERO || fn_sub > Decimal::ZERO {
            let is_inv_offset = matches!(
                debit_account.as_str(),
                accounts::INVENTORY_RAW
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::INTERCOMPANY_IN_TRANSIT
            );
            let mut by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
            let mut valid_line_totals = !invoice.lines.is_empty();
            if is_inv_offset && valid_line_totals {
                for l in &invoice.lines {
                    if l.line_total < Decimal::ZERO {
                        valid_line_totals = false;
                        break;
                    }
                    let opt_part = if l.part_id.as_str().trim().is_empty() {
                        None
                    } else {
                        Some(l.part_id.clone())
                    };
                    let entry = by_part.entry(opt_part).or_insert(Decimal::ZERO);
                    if let Some(sum) = entry.checked_add(l.line_total) {
                        *entry = sum;
                    } else {
                        valid_line_totals = false;
                        break;
                    }
                }
            }
            let has_any_part = is_inv_offset
                && valid_line_totals
                && by_part.keys().any(|k| k.is_some());
            let by_part_sum: Option<Decimal> = if has_any_part {
                by_part
                    .values()
                    .copied()
                    .try_fold(Decimal::ZERO, Decimal::checked_add)
            } else {
                None
            };
            let split_by_part = has_any_part
                && by_part.len() > 1
                && by_part_sum == Some(invoice.subtotal)
                && invoice.subtotal > Decimal::ZERO
                && by_part.values().all(|v| *v > Decimal::ZERO);

            if split_by_part {
                let entries: Vec<(Option<PartId>, Decimal)> = by_part.into_iter().collect();
                let mut fn_used = Decimal::ZERO;
                for (idx, (opt_part, tx_amt)) in entries.iter().enumerate() {
                    let fn_amt = if idx + 1 == entries.len() {
                        fn_sub.checked_sub(fn_used).unwrap_or(Decimal::ZERO)
                    } else if invoice.currency == functional_currency {
                        *tx_amt
                    } else {
                        let raw = fn_sub
                            .checked_mul(*tx_amt)
                            .and_then(|v| v.checked_div(invoice.subtotal))
                            .unwrap_or(Decimal::ZERO);
                        round_ccy(raw, functional_currency)
                            .min(fn_sub.checked_sub(fn_used).unwrap_or(Decimal::ZERO))
                    };
                    fn_used = fn_used.checked_add(fn_amt).unwrap_or(fn_sub);
                    lines.push(
                        make_line(
                            debit_account.clone(),
                            !is_credit_note,
                            *tx_amt,
                            invoice.currency,
                            fn_amt,
                            functional_currency,
                            format!(
                                "AP Invoice {} from {}",
                                invoice.invoice_id, invoice.seller.legal_name
                            ),
                        )
                        .with_wbs(invoice.wbs_id.clone())
                        .with_partner(invoice.partner_company.clone())
                        .with_part(opt_part.clone(), None),
                    );
                }
            } else {
                let single_part = if has_any_part && by_part.len() == 1 {
                    by_part.into_keys().next().flatten()
                } else {
                    None
                };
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
                    .with_partner(invoice.partner_company.clone())
                    .with_part(single_part, None),
                );
            }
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
            purchase: None,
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
        self.prepare_payable(store, actor, entry, sub_payload)
    }

    /// Stages a multi-line AP vendor bill (or vendor credit note) with explicit per-line accounts,
    /// debit/credit sides (supporting negative rebate/deduction lines), and optional [`DimensionTags`],
    /// booking ONE AP subledger obligation under `invoice.invoice_id`.
    pub fn prepare_ap_invoice_with_lines(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        distribution_lines: Vec<SubledgerDistributionLine>,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
        Authorizer::check(actor, Permission::PostInvoice, &invoice.company, None)?;
        validate_invoice(invoice, functional_currency)?;
        if distribution_lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "AP invoice '{}' requires at least one distribution line",
                invoice.invoice_id
            )));
        }

        let is_ic =
            invoice.kind == InvoiceKind::Intercompany || invoice.partner_company.is_some();
        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;
        let payable_account = AccountCode::from(if is_ic {
            accounts::INTERCOMPANY_PAYABLE
        } else {
            accounts::ACCOUNTS_PAYABLE
        });

        let (fn_sub, fn_tax, fn_wht, fn_grand) =
            functional_invoice_amounts(invoice, functional_currency)?;
        let posting_date = invoice.issue_datetime.date_naive();

        let mut net_dist_tx = Decimal::ZERO;
        for d in &distribution_lines {
            let has_explicit_fn = d.functional_amount.is_some_and(|f| f > Decimal::ZERO);
            if d.amount < Decimal::ZERO || (d.amount.is_zero() && !has_explicit_fn) {
                return Err(ErpError::Validation(format!(
                    "AP invoice '{}' distribution line '{}' amount must be positive",
                    invoice.invoice_id,
                    d.account.as_str()
                )));
            }
            if let Some(f) = d.functional_amount
                && f < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "AP invoice '{}' distribution line '{}' functional_amount must not be negative",
                    invoice.invoice_id,
                    d.account.as_str()
                )));
            }
            net_dist_tx += if d.is_debit { d.amount } else { -d.amount };
        }
        if net_dist_tx != invoice.subtotal {
            return Err(ErpError::Validation(format!(
                "AP invoice '{}' distribution lines net ({net_dist_tx}) != invoice subtotal ({})",
                invoice.invoice_id, invoice.subtotal
            )));
        }

        let mut lines = Vec::with_capacity(distribution_lines.len() + 3);
        let mut fn_net_used = Decimal::ZERO;
        let last_auto_idx = distribution_lines
            .iter()
            .rposition(|d| d.functional_amount.is_none());
        let explicit_fn_after_last_auto: Decimal = last_auto_idx.map_or(Decimal::ZERO, |idx| {
            distribution_lines[idx + 1..]
                .iter()
                .map(|d| {
                    let v = round_ccy(d.functional_amount.unwrap_or(Decimal::ZERO), functional_currency);
                    if d.is_debit { v } else { -v }
                })
                .sum()
        });
        for (idx, d) in distribution_lines.into_iter().enumerate() {
            let fn_amt = if let Some(explicit) = d.functional_amount {
                round_ccy(explicit, functional_currency)
            } else if invoice.currency == functional_currency {
                d.amount
            } else if Some(idx) == last_auto_idx {
                let remaining_target = fn_sub - explicit_fn_after_last_auto;
                let target = if d.is_debit {
                    remaining_target - fn_net_used
                } else {
                    fn_net_used - remaining_target
                };
                target.max(Decimal::ZERO)
            } else {
                round_ccy(d.amount * invoice.fx_rate_to_functional, functional_currency)
            };
            fn_net_used += if d.is_debit { fn_amt } else { -fn_amt };
            let effective_debit = if is_credit_note { !d.is_debit } else { d.is_debit };
            let mut jl = make_line(
                d.account,
                effective_debit,
                d.amount,
                invoice.currency,
                fn_amt,
                functional_currency,
                if d.memo.trim().is_empty() {
                    format!(
                        "AP Invoice {} from {}",
                        invoice.invoice_id, invoice.seller.legal_name
                    )
                } else {
                    d.memo
                },
            )
            .with_wbs(invoice.wbs_id.clone())
            .with_partner(invoice.partner_company.clone())
            .with_part(d.part_id, d.lot_id);
            if let Some(dims) = d.dimensions
                && !dims.is_empty()
            {
                jl = jl.with_dimensions(dims);
            }
            lines.push(jl);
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
            purchase: None,
            invoice_id: invoice.invoice_id.clone(),
            journal_entry_id: je_id,
            kind: invoice.kind,
            posting_date,
            due_date: invoice.due_date,
            counterparty_name: invoice.seller.legal_name.clone(),
            counterparty_tax_id: invoice.seller.tax_id.clone(),
            partner_company: invoice.partner_company.clone(),
            control_account: payable_account,
            currency: invoice.currency,
            functional_currency,
            booking_fx_rate: invoice.fx_rate_to_functional,
            grand_total: invoice.grand_total,
            functional_grand_total: fn_grand,
        };
        self.prepare_payable(store, actor, entry, sub_payload)
    }

    /// Posts a multi-line AP vendor bill with explicit distribution lines & dimensions.
    pub fn post_ap_invoice_with_lines(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        distribution_lines: Vec<SubledgerDistributionLine>,
    ) -> ErpResult<SubledgerInvoicePosting> {
        let (posting, batch) = self.prepare_ap_invoice_with_lines(
            store,
            actor,
            invoice,
            functional_currency,
            distribution_lines,
        )?;
        store.append(&batch)?;
        Ok(posting)
    }

    /// Reuse the approved receipt clearing, price variance and exchange differences.
    /// The caller must commit these events with the match and guard the bill at version zero.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_matched_ap_invoice(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        purchase: MatchedPurchase,
        seller_name: Option<&str>,
        seller_tax_id: Option<&str>,
        booking_fx_rate: Decimal,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
        Authorizer::check(actor, Permission::PostInvoice, &entry.company, None)?;
        Authorizer::check(actor, Permission::PostJournal, &entry.company, None)?;
        let source = entry.source_event_id.ok_or_else(|| {
            ErpError::Validation("matched invoice needs a purchase order event".into())
        })?;
        let matched = store.get(source)?.ok_or_else(|| {
            ErpError::NotFound(format!("purchase order match {source}"))
        })?;
        if matched.company != entry.company
            || matched.aggregate_type != "po"
            || matched.aggregate_id != purchase.po_id
            || matched.event_type != "po.invoice_matched"
            || matched.payload["invoice_id"] != purchase.invoice_number
            || matched.payload["journal_entry_id"] != entry.id
            || purchase.vendor_id.as_str().trim().is_empty()
            || purchase.invoice_number.trim().is_empty()
        {
            return Err(ErpError::Validation("invoice does not match its purchase order event".into()));
        }

        let control_account = AccountCode::from(accounts::ACCOUNTS_PAYABLE);
        let mut lines = entry.lines.iter().filter(|l| l.account == control_account).peekable();
        let first = lines.peek().ok_or_else(|| {
            ErpError::Validation("matched journal has no trade payable".into())
        })?;
        let currency = first.currency;
        let functional_currency = first.functional_currency;
        if booking_fx_rate <= Decimal::ZERO
            || (currency == functional_currency && booking_fx_rate != Decimal::ONE)
        {
            return Err(ErpError::Validation("invalid payable exchange rate".into()));
        }

        // Match accounting rounds per line. Summing the actual credits preserves those pennies.
        let mut grand_total = Decimal::ZERO;
        let mut functional_grand_total = Decimal::ZERO;
        for line in lines {
            if line.currency != currency || !line.debit.is_zero() || !line.functional_debit.is_zero() {
                return Err(ErpError::Validation("inconsistent matched payable lines".into()));
            }
            grand_total = grand_total.checked_add(line.credit).ok_or_else(|| {
                ErpError::Validation("matched payable amount overflow".into())
            })?;
            functional_grand_total = functional_grand_total
                .checked_add(line.functional_credit)
                .ok_or_else(|| ErpError::Validation("matched payable functional amount overflow".into()))?;
        }
        if grand_total <= Decimal::ZERO {
            return Err(ErpError::Validation("matched bill must have a positive balance".into()));
        }

        let invoice_id = purchase.bill_id(&entry.company);
        let payload = SubledgerInvoicePayload {
            invoice_id,
            journal_entry_id: entry.id.clone(),
            kind: InvoiceKind::Standard,
            posting_date: entry.posting_date,
            due_date: purchase.due_date.unwrap_or(entry.posting_date),
            counterparty_name: seller_name.filter(|s| !s.trim().is_empty())
                .unwrap_or(purchase.vendor_id.as_str()).to_owned(),
            counterparty_tax_id: seller_tax_id.unwrap_or_default().to_owned(),
            partner_company: None,
            control_account,
            currency,
            functional_currency,
            booking_fx_rate,
            grand_total,
            functional_grand_total,
            purchase: Some(purchase),
        };
        self.prepare_payable(store, actor, entry, payload)
    }

    fn prepare_payable(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        payload: SubledgerInvoicePayload,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
        let sub_ev = EventEnvelope::new(
            entry.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ap",
            &payload.invoice_id,
            "ap.invoice_posted",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(date_to_utc(entry.posting_date));
        let subledger_event_id = sub_ev.id;
        let (journal, batch) = self.prepare_journal_checked(store, actor, entry, vec![sub_ev])?;
        let posting = SubledgerInvoicePosting {
            invoice_id: payload.invoice_id,
            subledger: SubledgerKind::Ap,
            journal,
            subledger_event_id,
            control_account: payload.control_account,
            functional_grand_total: payload.functional_grand_total,
        };
        Ok((posting, batch))
    }

    /// Check the whole payment timeline and return the active revaluation at settlement.
    pub fn validate_ap_payment_date(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        item: &OpenItem,
        date: NaiveDate,
        amount: Decimal,
        booked_fn: Decimal,
    ) -> ErpResult<Decimal> {
        if date < item.issue_date {
            return Err(ErpError::Validation(format!(
                "payment date {} precedes AP invoice '{}' posting date {}",
                date, item.invoice_id, item.issue_date
            )));
        }

        // Verify the invoice's open balance never drops below zero on payment_date or any
        // subsequent event date (preventing temporal reversal paradoxes where a backdated
        // payment settles an invoice before a prior payment's later-dated reversal takes effect).
        self.ensure_subledger_timeline_non_negative(
            store,
            company,
            SubledgerKind::Ap,
            &item.invoice_id,
            false,
            date,
            amount,
            booked_fn,
            "post AP payment",
        )?;

        // Reject payments on or before any FX revaluation that has not already been reversed
        // on or before payment_date (including auto-reversed revaluations reversed later).
        self.ensure_no_blocking_fx_revaluation(
            store,
            company,
            SubledgerKind::Ap,
            &item.invoice_id,
            date,
            "post AP payment",
        )?;

        // Query active revaluation deltas at NaiveDate::MAX (matching open_ap_items(NaiveDate::MAX))
        // and forbid backdating before an existing unreversed settlement whenever an active
        // revaluation delta exists so partial settlements can never double-clear 6110/2100.
        let active_reval = self
            .active_revaluation_deltas(store, company, NaiveDate::MAX)?
            .get(&(SubledgerKind::Ap, item.invoice_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (latest_settle_date, any_reval_cleared, latest_reversal_date) = self
            .latest_unreversed_settlement_info(
                store,
                company,
                SubledgerKind::Ap,
                &item.invoice_id,
            )?;
        if let Some(latest_rev) = latest_reversal_date
            && date < latest_rev
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate AP payment for '{}' to {} before reversal date {} of a prior reversed settlement or credit-note application",
                item.invoice_id, date, latest_rev
            )));
        }
        if (!active_reval.is_zero() || any_reval_cleared)
            && let Some(latest) = latest_settle_date
            && date < latest
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate AP payment for '{}' to {} before existing unreversed settlement on {} while FX revaluation clearing is active",
                item.invoice_id, date, latest
            )));
        }

        Ok(active_reval)
    }

    /// Posts a Vendor Payment against an open AP invoice, automatically booking Realized FX
    /// Gain/Loss (`6100`) whenever the settlement FX rate differs from the invoice booking rate.
    pub fn post_ap_payment(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        payment: &ApPaymentRequest,
    ) -> ErpResult<SubledgerSettlementPosting> {
        let je_id = format!("AP-PAY-{}", payment.payment_id);
        let versions =
            SettlementVersions::read(store, ("ap", &payment.invoice_id), ("journal", &je_id))?;
        let (posted, events) = self.prepare_ap_payment(store, actor, payment)?;
        versions.append(store, &events)?;
        Ok(posted)
    }

    /// The caller commits the payment and any check against the same snapshot.
    pub fn prepare_ap_payment(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        payment: &ApPaymentRequest,
    ) -> ErpResult<(SubledgerSettlementPosting, Vec<EventEnvelope>)> {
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

        let je_id = format!("AP-PAY-{}", payment.payment_id);

        // Validate remaining open balance across ALL unreversed settlements regardless of date
        // so backdated payments cannot double-settle an already paid invoice.
        let open_items = self.open_ap_items(store, &payment.company, NaiveDate::MAX)?;
        let item = open_items
            .into_iter()
            .find(|i| i.invoice_id == payment.invoice_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open AP invoice '{}' not found for company '{}' on {}",
                    payment.invoice_id, payment.company, payment.payment_date
                ))
            })?;

        if item.open_amount <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot post AP payment against credit note '{}' (open_amount={})",
                item.invoice_id, item.open_amount
            )));
        }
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
            let scaled = payment
                .amount
                .checked_mul(item.booking_fx_rate)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "AP payment '{}' booked functional amount numeric overflow",
                        payment.payment_id
                    ))
                })?;
            round_ccy(scaled, fn_ccy).min(item.open_functional_amount)
        };
        let cash_fn = if payment.currency == fn_ccy {
            payment.amount
        } else {
            let scaled = payment
                .amount
                .checked_mul(payment.fx_rate_to_functional)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "AP payment '{}' cash functional amount numeric overflow",
                        payment.payment_id
                    ))
                })?;
            round_ccy(scaled, fn_ccy)
        };

        let active_reval = self.validate_ap_payment_date(
            store, &payment.company, &item, payment.payment_date, payment.amount, booked_fn,
        )?;
        let reval_cleared = if active_reval.is_zero() {
            Decimal::ZERO
        } else if payment.amount == item.open_amount {
            active_reval
        } else {
            let num = active_reval.checked_mul(payment.amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "AP payment '{}' revaluation clearing multiplication overflow",
                    payment.payment_id
                ))
            })?;
            let frac = num.checked_div(item.open_amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "AP payment '{}' revaluation clearing division overflow",
                    payment.payment_id
                ))
            })?;
            round_ccy(frac, fn_ccy)
        };
        let control_clear_fn = booked_fn.checked_add(reval_cleared).ok_or_else(|| {
            ErpError::Validation(format!(
                "AP payment '{}' control clearing amount numeric overflow",
                payment.payment_id
            ))
        })?;

        // Paying a liability: if cash_fn < booked_fn => Gain (+); if cash_fn > booked_fn => Loss (-).
        let realized_fx_gain_loss = booked_fn.checked_sub(cash_fn).ok_or_else(|| {
            ErpError::Validation(format!(
                "AP payment '{}' realized FX gain/loss numeric overflow",
                payment.payment_id
            ))
        })?;

        let cash_account = payment
            .cash_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::CASH));

        let mut lines = Vec::new();
        if control_clear_fn >= Decimal::ZERO {
            lines.push(
                make_line(
                    item.control_account.clone(),
                    true,
                    payment.amount,
                    payment.currency,
                    control_clear_fn,
                    fn_ccy,
                    format!("AP Payment {} settling {}", payment.payment_id, item.invoice_id),
                )
                .with_partner(item.partner_company.clone()),
            );
        } else {
            // Revaluation write-down exceeded remaining booked functional amount (e.g., JPY penny
            // residual on final installment): clear tx amount with 0 fn debit and post the exact
            // functional credit adjustment so GL 2100 and 6110 reconcile to 0.00.
            lines.push(
                make_line(
                    item.control_account.clone(),
                    true,
                    payment.amount,
                    payment.currency,
                    Decimal::ZERO,
                    fn_ccy,
                    format!("AP Payment {} settling {}", payment.payment_id, item.invoice_id),
                )
                .with_partner(item.partner_company.clone()),
            );
            lines.push(
                make_line(
                    item.control_account.clone(),
                    false,
                    Decimal::ZERO,
                    payment.currency,
                    -control_clear_fn,
                    fn_ccy,
                    format!(
                        "AP Payment {} FX revaluation carrying adjustment for {}",
                        payment.payment_id, item.invoice_id
                    ),
                )
                .with_partner(item.partner_company.clone()),
            );
        }
        lines.push(make_line(
            cash_account,
            false,
            payment.amount,
            payment.currency,
            cash_fn,
            fn_ccy,
            format!("Cash disbursement {} for {}", payment.payment_id, item.invoice_id),
        ));

        if reval_cleared > Decimal::ZERO {
            // Prior AP revaluation increased liability (DR 6110 / CR 2100); reverse by crediting 6110.
            lines.push(make_line(
                self.coa.resolve_fx_unrealized_account(),
                false,
                Decimal::ZERO,
                payment.currency,
                reval_cleared,
                fn_ccy,
                format!("Reclassify unrealized FX loss on AP payment {}", payment.payment_id),
            ));
        } else if reval_cleared < Decimal::ZERO {
            // Prior AP revaluation decreased liability (DR 2100 / CR 6110); reverse by debiting unrealized FX.
            lines.push(make_line(
                self.coa.resolve_fx_unrealized_account(),
                true,
                Decimal::ZERO,
                payment.currency,
                -reval_cleared,
                fn_ccy,
                format!("Reclassify unrealized FX gain on AP payment {}", payment.payment_id),
            ));
        }

        if realized_fx_gain_loss > Decimal::ZERO {
            // FX Gain -> Credit realized FX gain/loss (zero in foreign tx currency; functional currency gain).
            lines.push(make_line(
                self.coa.resolve_fx_realized_account(),
                false,
                Decimal::ZERO,
                payment.currency,
                realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX gain on AP payment {}", payment.payment_id),
            ));
        } else if realized_fx_gain_loss < Decimal::ZERO {
            // FX Loss -> Debit realized FX gain/loss.
            lines.push(make_line(
                self.coa.resolve_fx_realized_account(),
                true,
                Decimal::ZERO,
                payment.currency,
                -realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX loss on AP payment {}", payment.payment_id),
            ));
        }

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
            revaluation_delta_cleared: reval_cleared,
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

        let remaining_open_amount = item.open_amount.checked_sub(payment.amount).ok_or_else(|| {
            ErpError::Validation(format!(
                "AP payment '{}' remaining open amount numeric overflow",
                payment.payment_id
            ))
        })?;
        let remaining_open_functional_amount = item
            .open_functional_amount
            .checked_sub(booked_fn)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "AP payment '{}' remaining functional balance numeric overflow",
                    payment.payment_id
                ))
            })?;
        let (journal, events) = self.prepare_journal_checked(store, actor, entry, vec![sub_ev])?;
        let posting = SubledgerSettlementPosting {
            settlement_id: payment.payment_id.clone(),
            invoice_id: payment.invoice_id.clone(),
            subledger: SubledgerKind::Ap,
            journal,
            subledger_event_id: sub_ev_id,
            settled_amount: payment.amount,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
            remaining_open_amount,
            remaining_open_functional_amount,
        };
        Ok((posting, events))
    }

    /// Validates and stages a Customer Invoice (`TaxInvoice`) for the AR subledger and Universal
    /// Journal without appending to `store`, allowing callers to commit AR + companion events in a
    /// single atomic `store.append(&batch)` call.
    pub fn prepare_ar_invoice(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        revenue_account: Option<AccountCode>,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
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
            functional_invoice_amounts(invoice, functional_currency)?;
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
            purchase: None,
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

        let (journal, batch) = self.prepare_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok((
            SubledgerInvoicePosting {
                invoice_id: invoice.invoice_id.clone(),
                subledger: SubledgerKind::Ar,
                journal,
                subledger_event_id: sub_ev_id,
                control_account: receivable_account,
                functional_grand_total: fn_grand,
            },
            batch,
        ))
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
        let (posting, batch) =
            self.prepare_ar_invoice(store, actor, invoice, functional_currency, revenue_account)?;
        store.append(&batch)?;
        Ok(posting)
    }

    /// Stages a multi-line AR customer invoice (or credit note) with explicit per-line revenue
    /// accounts, negative deduction expense lines (e.g. grain drying/storage/checkoff), and
    /// per-line [`DimensionTags`].
    pub fn prepare_ar_invoice_with_lines(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        distribution_lines: Vec<SubledgerDistributionLine>,
    ) -> ErpResult<(SubledgerInvoicePosting, Vec<EventEnvelope>)> {
        Authorizer::check(actor, Permission::PostInvoice, &invoice.company, None)?;
        validate_invoice(invoice, functional_currency)?;
        if distribution_lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "AR invoice '{}' requires at least one distribution line",
                invoice.invoice_id
            )));
        }

        let is_ic =
            invoice.kind == InvoiceKind::Intercompany || invoice.partner_company.is_some();
        let is_credit_note = invoice.kind == InvoiceKind::CreditNote;
        let receivable_account = AccountCode::from(if is_ic {
            accounts::INTERCOMPANY_RECEIVABLE
        } else {
            accounts::ACCOUNTS_RECEIVABLE
        });

        let (fn_sub, fn_tax, fn_wht, fn_grand) =
            functional_invoice_amounts(invoice, functional_currency)?;
        let posting_date = invoice.issue_datetime.date_naive();

        let mut net_credit_tx = Decimal::ZERO;
        for d in &distribution_lines {
            if d.amount <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "AR invoice '{}' distribution line '{}' amount must be positive",
                    invoice.invoice_id,
                    d.account.as_str()
                )));
            }
            net_credit_tx += if d.is_debit { -d.amount } else { d.amount };
        }
        if net_credit_tx != invoice.subtotal {
            return Err(ErpError::Validation(format!(
                "AR invoice '{}' distribution lines net credit ({net_credit_tx}) != invoice subtotal ({})",
                invoice.invoice_id, invoice.subtotal
            )));
        }

        let mut lines = Vec::with_capacity(distribution_lines.len() + 3);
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

        let mut fn_net_credit_used = Decimal::ZERO;
        let last_idx = distribution_lines.len() - 1;
        for (idx, d) in distribution_lines.into_iter().enumerate() {
            let fn_amt = if invoice.currency == functional_currency {
                d.amount
            } else if idx == last_idx {
                let target = if d.is_debit {
                    fn_net_credit_used - fn_sub
                } else {
                    fn_sub - fn_net_credit_used
                };
                target.max(Decimal::ZERO)
            } else {
                round_ccy(d.amount * invoice.fx_rate_to_functional, functional_currency)
            };
            fn_net_credit_used += if d.is_debit { -fn_amt } else { fn_amt };
            let effective_debit = if is_credit_note { !d.is_debit } else { d.is_debit };
            let mut jl = make_line(
                d.account,
                effective_debit,
                d.amount,
                invoice.currency,
                fn_amt,
                functional_currency,
                if d.memo.trim().is_empty() {
                    format!(
                        "AR Revenue {} to {}",
                        invoice.invoice_id, invoice.buyer.legal_name
                    )
                } else {
                    d.memo
                },
            )
            .with_wbs(invoice.wbs_id.clone())
            .with_partner(invoice.partner_company.clone())
            .with_part(d.part_id, d.lot_id);
            if let Some(dims) = d.dimensions
                && !dims.is_empty()
            {
                jl = jl.with_dimensions(dims);
            }
            lines.push(jl);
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
            purchase: None,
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

        let (journal, batch) = self.prepare_journal_checked(store, actor, entry, vec![sub_ev])?;
        Ok((
            SubledgerInvoicePosting {
                invoice_id: invoice.invoice_id.clone(),
                subledger: SubledgerKind::Ar,
                journal,
                subledger_event_id: sub_ev_id,
                control_account: receivable_account,
                functional_grand_total: fn_grand,
            },
            batch,
        ))
    }

    /// Posts a multi-line AR customer invoice with explicit distribution lines & dimensions.
    pub fn post_ar_invoice_with_lines(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        invoice: &TaxInvoice,
        functional_currency: Currency,
        distribution_lines: Vec<SubledgerDistributionLine>,
    ) -> ErpResult<SubledgerInvoicePosting> {
        let (posting, batch) = self.prepare_ar_invoice_with_lines(
            store,
            actor,
            invoice,
            functional_currency,
            distribution_lines,
        )?;
        store.append(&batch)?;
        Ok(posting)
    }

    /// Refunds an unapplied AR customer credit note directly from cash/bank (`Dr 1200 / Cr cash`),
    /// clearing the negative open AR credit item so subledger and GL `1200` remain reconciled.
    pub fn post_ar_credit_refund(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        req: &ArCreditRefundRequest,
    ) -> ErpResult<SubledgerSettlementPosting> {
        Authorizer::check(actor, Permission::PostJournal, &req.company, None)?;
        if req.refund_id.trim().is_empty() {
            return Err(ErpError::Validation("refund_id must not be empty".into()));
        }
        if req.amount <= Decimal::ZERO {
            return Err(ErpError::Validation("refund amount must be positive".into()));
        }

        let je_id = format!("AR-REFUND-{}", req.refund_id);
        let versions =
            SettlementVersions::read(store, ("ar", &req.credit_note_id), ("journal", &je_id))?;
        let open_items = self.open_ar_items(store, &req.company, NaiveDate::MAX)?;
        let cn = open_items
            .into_iter()
            .find(|i| i.invoice_id == req.credit_note_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open AR credit note '{}' not found for company '{}'",
                    req.credit_note_id, req.company
                ))
            })?;
        if cn.open_amount >= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "AR item '{}' is not an unapplied credit note (open_amount={})",
                cn.invoice_id, cn.open_amount
            )));
        }
        let available = -cn.open_amount;
        if req.amount > available {
            return Err(ErpError::Validation(format!(
                "refund amount ({}) exceeds unapplied credit note balance ({}) on '{}'",
                req.amount, available, cn.invoice_id
            )));
        }
        if req.currency != cn.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: cn.currency,
                actual: req.currency,
            });
        }
        let fn_ccy = cn.functional_currency;
        let booked_fn = if req.amount == available {
            -cn.open_functional_amount
        } else {
            round_ccy(req.amount * cn.booking_fx_rate, fn_ccy).min(-cn.open_functional_amount)
        };
        self.ensure_subledger_timeline_non_negative(
            store,
            &req.company,
            SubledgerKind::Ar,
            &cn.invoice_id,
            true,
            req.refund_date,
            req.amount,
            booked_fn,
            "refund credit note",
        )?;
        let cash_account = req
            .cash_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::CASH));
        let lines = vec![
            make_line(
                cn.control_account.clone(),
                true,
                req.amount,
                req.currency,
                booked_fn,
                fn_ccy,
                format!("AR Credit Refund {} settling {}", req.refund_id, cn.invoice_id),
            ),
            make_line(
                cash_account,
                false,
                req.amount,
                req.currency,
                booked_fn,
                fn_ccy,
                format!("Cash refund {} for {}", req.refund_id, cn.invoice_id),
            ),
        ];

        let entry = JournalEntry {
            id: je_id.clone(),
            company: req.company.clone(),
            posting_date: req.refund_date,
            document_date: req.refund_date,
            period: FiscalPeriod::from_date(req.refund_date),
            reference: if req.reference.trim().is_empty() {
                req.refund_id.clone()
            } else {
                req.reference.clone()
            },
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let sub_payload = SubledgerSettlementPayload {
            settlement_id: req.refund_id.clone(),
            invoice_id: cn.invoice_id.clone(),
            journal_entry_id: je_id.clone(),
            settlement_date: req.refund_date,
            currency: req.currency,
            functional_currency: fn_ccy,
            amount: req.amount,
            settlement_fx_rate: cn.booking_fx_rate,
            booked_functional_amount: booked_fn,
            cash_functional_amount: booked_fn,
            realized_fx_gain_loss: Decimal::ZERO,
            revaluation_delta_cleared: Decimal::ZERO,
        };
        let sub_ev = EventEnvelope::new(
            req.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "ar",
            &cn.invoice_id,
            "ar.credit_note_refunded",
            serde_json::to_value(&sub_payload)?,
        )
        .with_occurred_at(date_to_utc(req.refund_date));
        let sub_ev_id = sub_ev.id;

        let journal = versions.commit(self, store, actor, entry, sub_ev)?;
        Ok(SubledgerSettlementPosting {
            settlement_id: req.refund_id.clone(),
            invoice_id: cn.invoice_id,
            subledger: SubledgerKind::Ar,
            journal,
            subledger_event_id: sub_ev_id,
            settled_amount: req.amount,
            booked_functional_amount: booked_fn,
            cash_functional_amount: booked_fn,
            realized_fx_gain_loss: Decimal::ZERO,
            remaining_open_amount: -(available - req.amount),
            remaining_open_functional_amount: -((-cn.open_functional_amount) - booked_fn),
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
        let je_id = format!("AR-REC-{}", receipt.receipt_id);
        let versions =
            SettlementVersions::read(store, ("ar", &receipt.invoice_id), ("journal", &je_id))?;
        let (posted, events) = self.prepare_ar_receipt(store, actor, receipt)?;
        versions.append(store, &events)?;
        Ok(posted)
    }

    /// The caller commits the receipt and its funding source against the same snapshot.
    pub fn prepare_ar_receipt(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        receipt: &ArReceiptRequest,
    ) -> ErpResult<(SubledgerSettlementPosting, Vec<EventEnvelope>)> {
        Authorizer::check_any(
            actor,
            &[Permission::PostJournal, Permission::CollectPayment],
            &receipt.company,
            None,
        )?;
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

        let je_id = format!("AR-REC-{}", receipt.receipt_id);

        // Validate remaining open balance across ALL unreversed settlements regardless of date
        // so backdated receipts cannot double-settle an already settled invoice.
        let open_items = self.open_ar_items(store, &receipt.company, NaiveDate::MAX)?;
        let item = open_items
            .into_iter()
            .find(|i| i.invoice_id == receipt.invoice_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open AR invoice '{}' not found for company '{}' on {}",
                    receipt.invoice_id, receipt.company, receipt.receipt_date
                ))
            })?;

        if item.open_amount <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "cannot post AR receipt against credit note '{}' (open_amount={})",
                item.invoice_id, item.open_amount
            )));
        }
        if receipt.receipt_date < item.issue_date {
            return Err(ErpError::Validation(format!(
                "receipt date {} precedes AR invoice '{}' posting date {}",
                receipt.receipt_date, item.invoice_id, item.issue_date
            )));
        }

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
            let scaled = receipt
                .amount
                .checked_mul(item.booking_fx_rate)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "AR receipt '{}' booked functional amount numeric overflow",
                        receipt.receipt_id
                    ))
                })?;
            round_ccy(scaled, fn_ccy).min(item.open_functional_amount)
        };
        let cash_fn = if receipt.currency == fn_ccy {
            receipt.amount
        } else {
            let scaled = receipt
                .amount
                .checked_mul(receipt.fx_rate_to_functional)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "AR receipt '{}' cash functional amount numeric overflow",
                        receipt.receipt_id
                    ))
                })?;
            round_ccy(scaled, fn_ccy)
        };

        // Verify the invoice's open balance never drops below zero on receipt_date or any
        // subsequent event date (preventing temporal reversal paradoxes).
        self.ensure_subledger_timeline_non_negative(
            store,
            &receipt.company,
            SubledgerKind::Ar,
            &item.invoice_id,
            false,
            receipt.receipt_date,
            receipt.amount,
            booked_fn,
            "post AR receipt",
        )?;

        // Reject receipts on or before any FX revaluation that has not already been reversed
        // on or before receipt_date (including auto-reversed revaluations reversed later).
        self.ensure_no_blocking_fx_revaluation(
            store,
            &receipt.company,
            SubledgerKind::Ar,
            &item.invoice_id,
            receipt.receipt_date,
            "post AR receipt",
        )?;

        // Query active revaluation deltas at NaiveDate::MAX (matching open_ar_items(NaiveDate::MAX))
        // and forbid backdating before an existing unreversed settlement whenever an active
        // revaluation delta exists so partial settlements can never double-clear 6110/1200.
        let active_reval = self
            .active_revaluation_deltas(store, &receipt.company, NaiveDate::MAX)?
            .get(&(SubledgerKind::Ar, item.invoice_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (latest_settle_date, any_reval_cleared, latest_reversal_date) = self
            .latest_unreversed_settlement_info(
                store,
                &receipt.company,
                SubledgerKind::Ar,
                &item.invoice_id,
            )?;
        if let Some(latest_rev) = latest_reversal_date
            && receipt.receipt_date < latest_rev
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate AR receipt for '{}' to {} before reversal date {} of a prior reversed settlement or credit-note application",
                item.invoice_id, receipt.receipt_date, latest_rev
            )));
        }
        if (!active_reval.is_zero() || any_reval_cleared)
            && let Some(latest) = latest_settle_date
            && receipt.receipt_date < latest
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate AR receipt for '{}' to {} before existing unreversed settlement on {} while FX revaluation clearing is active",
                item.invoice_id, receipt.receipt_date, latest
            )));
        }

        let reval_cleared = if active_reval.is_zero() {
            Decimal::ZERO
        } else if receipt.amount == item.open_amount {
            active_reval
        } else {
            let num = active_reval.checked_mul(receipt.amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "AR receipt '{}' revaluation clearing multiplication overflow",
                    receipt.receipt_id
                ))
            })?;
            let frac = num.checked_div(item.open_amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "AR receipt '{}' revaluation clearing division overflow",
                    receipt.receipt_id
                ))
            })?;
            round_ccy(frac, fn_ccy)
        };
        let control_clear_fn = booked_fn.checked_add(reval_cleared).ok_or_else(|| {
            ErpError::Validation(format!(
                "AR receipt '{}' control clearing amount numeric overflow",
                receipt.receipt_id
            ))
        })?;

        // Collecting a receivable: if cash_fn > booked_fn => Gain (+); if cash_fn < booked_fn => Loss (-).
        let realized_fx_gain_loss = cash_fn.checked_sub(booked_fn).ok_or_else(|| {
            ErpError::Validation(format!(
                "AR receipt '{}' realized FX gain/loss numeric overflow",
                receipt.receipt_id
            ))
        })?;

        let cash_account = receipt
            .cash_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::CASH));

        let tender = match cash_account.as_str() {
            accounts::PROCESSOR_CLEARING => "Card",
            accounts::CASH | accounts::UNDEPOSITED_FUNDS => "Cash",
            _ => "Customer",
        };
        let mut memo = format!("{tender} receipt {}", receipt.receipt_id);
        if receipt.receipt_id != item.invoice_id {
            memo.push_str(&format!(" for {}", item.invoice_id));
        }
        let mut lines = vec![make_line(
            cash_account,
            true,
            receipt.amount,
            receipt.currency,
            cash_fn,
            fn_ccy,
            memo,
        )];
        if control_clear_fn >= Decimal::ZERO {
            lines.push(
                make_line(
                    item.control_account.clone(),
                    false,
                    receipt.amount,
                    receipt.currency,
                    control_clear_fn,
                    fn_ccy,
                    format!("AR Receipt {} settling {}", receipt.receipt_id, item.invoice_id),
                )
                .with_partner(item.partner_company.clone()),
            );
        } else {
            // Revaluation write-down exceeded remaining booked functional amount: clear tx amount
            // with 0 fn credit and post the exact functional debit adjustment so GL 1200 & 6110 clear to 0.00.
            lines.push(
                make_line(
                    item.control_account.clone(),
                    false,
                    receipt.amount,
                    receipt.currency,
                    Decimal::ZERO,
                    fn_ccy,
                    format!("AR Receipt {} settling {}", receipt.receipt_id, item.invoice_id),
                )
                .with_partner(item.partner_company.clone()),
            );
            lines.push(
                make_line(
                    item.control_account.clone(),
                    true,
                    Decimal::ZERO,
                    receipt.currency,
                    -control_clear_fn,
                    fn_ccy,
                    format!(
                        "AR Receipt {} FX revaluation carrying adjustment for {}",
                        receipt.receipt_id, item.invoice_id
                    ),
                )
                .with_partner(item.partner_company.clone()),
            );
        }

        if reval_cleared > Decimal::ZERO {
            // Prior AR revaluation increased receivable; reverse by debiting unrealized FX.
            lines.push(make_line(
                self.coa.resolve_fx_unrealized_account(),
                true,
                Decimal::ZERO,
                receipt.currency,
                reval_cleared,
                fn_ccy,
                format!("Reclassify unrealized FX gain on AR receipt {}", receipt.receipt_id),
            ));
        } else if reval_cleared < Decimal::ZERO {
            // Prior AR revaluation decreased receivable; reverse by crediting unrealized FX.
            lines.push(make_line(
                self.coa.resolve_fx_unrealized_account(),
                false,
                Decimal::ZERO,
                receipt.currency,
                -reval_cleared,
                fn_ccy,
                format!("Reclassify unrealized FX loss on AR receipt {}", receipt.receipt_id),
            ));
        }

        if realized_fx_gain_loss > Decimal::ZERO {
            lines.push(make_line(
                self.coa.resolve_fx_realized_account(),
                false,
                Decimal::ZERO,
                receipt.currency,
                realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX gain on AR receipt {}", receipt.receipt_id),
            ));
        } else if realized_fx_gain_loss < Decimal::ZERO {
            lines.push(make_line(
                self.coa.resolve_fx_realized_account(),
                true,
                Decimal::ZERO,
                receipt.currency,
                -realized_fx_gain_loss,
                fn_ccy,
                format!("Realized FX loss on AR receipt {}", receipt.receipt_id),
            ));
        }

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
            journal_entry_id: je_id.clone(),
            settlement_date: receipt.receipt_date,
            currency: receipt.currency,
            functional_currency: fn_ccy,
            amount: receipt.amount,
            settlement_fx_rate: receipt.fx_rate_to_functional,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
            revaluation_delta_cleared: reval_cleared,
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

        let remaining_open_amount = item.open_amount.checked_sub(receipt.amount).ok_or_else(|| {
            ErpError::Validation(format!(
                "AR receipt '{}' remaining open amount numeric overflow",
                receipt.receipt_id
            ))
        })?;
        let remaining_open_functional_amount = item
            .open_functional_amount
            .checked_sub(booked_fn)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "AR receipt '{}' remaining functional balance numeric overflow",
                    receipt.receipt_id
                ))
            })?;
        let (journal, events) = self.prepare_journal_checked(store, actor, entry, vec![sub_ev])?;
        let posted = SubledgerSettlementPosting {
            settlement_id: receipt.receipt_id.clone(),
            invoice_id: receipt.invoice_id.clone(),
            subledger: SubledgerKind::Ar,
            journal,
            subledger_event_id: sub_ev_id,
            settled_amount: receipt.amount,
            booked_functional_amount: booked_fn,
            cash_functional_amount: cash_fn,
            realized_fx_gain_loss,
            remaining_open_amount,
            remaining_open_functional_amount,
        };
        Ok((posted, events))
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

    /// Include settled documents and the same unreversed entries that determine their balances.
    pub fn receivables(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<Receivables> {
        let mut result = Receivables::default();
        result.items = self.project_items(store, company, SubledgerKind::Ar, as_of, Some(&mut result.activity))?;
        for history in result.activity.values_mut() {
            history.sort_by_key(|entry| entry.date);
        }
        Ok(result)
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

    /// Explicitly applies an unapplied AP or AR credit note against a specific open target invoice,
    /// reducing both the credit note's unapplied balance and the target invoice's open balance.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_credit_note(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        kind: SubledgerKind,
        company: &CompanyCode,
        credit_note_id: &str,
        target_invoice_id: &str,
        amount: Decimal,
        apply_date: NaiveDate,
    ) -> ErpResult<EventId> {
        match kind {
            SubledgerKind::Ar => Authorizer::check_any(
                actor,
                &[Permission::PostJournal, Permission::CollectPayment],
                company,
                None,
            )?,
            SubledgerKind::Ap => Authorizer::check(actor, Permission::PostJournal, company, None)?,
        }
        self.validate_entry_period_writable(
            store,
            actor,
            company,
            FiscalPeriod::from_date(apply_date),
            apply_date,
        )?;
        if amount <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "credit note application amount must be positive".into(),
            ));
        }

        let (agg_type, ev_type, used_type) = match kind {
            SubledgerKind::Ap => ("ap", "ap.credit_note_applied", "ap.credit_note_used"),
            SubledgerKind::Ar => ("ar", "ar.credit_note_applied", "ar.credit_note_used"),
        };
        let versions = SettlementVersions::read(
            store,
            (agg_type, target_invoice_id),
            (agg_type, credit_note_id),
        )?;
        let open_items = self.compute_open_items(store, company, kind, NaiveDate::MAX)?;
        let cn = open_items
            .iter()
            .find(|i| i.invoice_id == credit_note_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open credit note '{credit_note_id}' not found for company '{company}'"
                ))
            })?;
        if cn.original_amount >= Decimal::ZERO || cn.open_amount >= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "'{credit_note_id}' is not an unapplied credit note (open_amount={})",
                cn.open_amount
            )));
        }
        let target = open_items
            .iter()
            .find(|i| i.invoice_id == target_invoice_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open invoice '{target_invoice_id}' not found for company '{company}'"
                ))
            })?;
        if target.open_amount <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "target '{target_invoice_id}' is not an open positive invoice"
            )));
        }
        if cn.currency != target.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: target.currency,
                actual: cn.currency,
            });
        }
        if cn.control_account != target.control_account {
            return Err(ErpError::Validation(format!(
                "credit note '{credit_note_id}' control account ({}) differs from target invoice '{target_invoice_id}' ({})",
                cn.control_account.as_str(),
                target.control_account.as_str()
            )));
        }
        if cn.partner_company != target.partner_company {
            return Err(ErpError::Validation(format!(
                "credit note '{credit_note_id}' partner company ({:?}) differs from target invoice '{target_invoice_id}' ({:?})",
                cn.partner_company, target.partner_company
            )));
        }
        if cn.counterparty_name != target.counterparty_name
            || cn.counterparty_tax_id != target.counterparty_tax_id
        {
            return Err(ErpError::Validation(format!(
                "credit note '{credit_note_id}' counterparty ('{}' / '{}') differs from target invoice '{target_invoice_id}' ('{}' / '{}')",
                cn.counterparty_name,
                cn.counterparty_tax_id,
                target.counterparty_name,
                target.counterparty_tax_id
            )));
        }
        if apply_date < cn.issue_date || apply_date < target.issue_date {
            return Err(ErpError::Validation(format!(
                "credit note application date {apply_date} precedes credit note ({}) or target invoice ({}) posting date",
                cn.issue_date, target.issue_date
            )));
        }

        self.ensure_no_blocking_fx_revaluation(
            store,
            company,
            kind,
            target_invoice_id,
            apply_date,
            "apply credit note",
        )?;
        self.ensure_no_blocking_fx_revaluation(
            store,
            company,
            kind,
            credit_note_id,
            apply_date,
            "apply credit note",
        )?;

        let cn_avail = -cn.open_amount;
        let cn_avail_fn = -cn.open_functional_amount;
        let scale = cn_avail.scale().max(target.open_amount.scale()).max(amount.scale());
        let to_units = |d: Decimal| -> ErpResult<u128> {
            let factor = 10u128
                .checked_pow(scale - d.scale())
                .ok_or_else(|| ErpError::Validation("credit note application scale overflow".into()))?;
            d.mantissa()
                .unsigned_abs()
                .checked_mul(factor)
                .ok_or_else(|| ErpError::Validation("credit note application amount overflow".into()))
        };
        let cn_avail_u = to_units(cn_avail)?;
        let target_open_u = to_units(target.open_amount)?;
        let amount_u = to_units(amount)?;
        let settled_units =
            bomcad_erp_kernel::settlement::apply_credit(cn_avail_u, target_open_u, amount_u)
                .map_err(|err| match err {
                    bomcad_erp_kernel::settlement::SettlementError::NonPositive => {
                        ErpError::Validation("credit note application amount must be positive".into())
                    }
                    bomcad_erp_kernel::settlement::SettlementError::ExceedsCredit => ErpError::Validation(format!(
                        "application amount ({amount}) exceeds unapplied credit note balance ({cn_avail}) on '{credit_note_id}'"
                    )),
                    bomcad_erp_kernel::settlement::SettlementError::ExceedsTarget => ErpError::Validation(format!(
                        "application amount ({amount}) exceeds open balance ({}) on target invoice '{target_invoice_id}'",
                        target.open_amount
                    )),
                    bomcad_erp_kernel::settlement::SettlementError::DepositOverspent => {
                        ErpError::Validation("credit note application balance exceeded".into())
                    }
                })?;

        let fn_ccy = target.functional_currency;
        let target_fn = if settled_units.target_remaining() == 0 {
            target.open_functional_amount
        } else {
            let scaled = amount.checked_mul(target.booking_fx_rate).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application target functional amount numeric overflow on '{target_invoice_id}'"
                ))
            })?;
            round_ccy(scaled, fn_ccy).min(target.open_functional_amount)
        };
        let cn_fn = if settled_units.credit_remaining() == 0 {
            cn_avail_fn
        } else {
            let scaled = amount.checked_mul(cn.booking_fx_rate).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application functional amount numeric overflow on '{credit_note_id}'"
                ))
            })?;
            round_ccy(scaled, fn_ccy).min(cn_avail_fn)
        };

        // Verify neither the target invoice nor the credit note drops below zero on apply_date
        // or any subsequent event date (preventing temporal reversal paradoxes).
        self.ensure_subledger_timeline_non_negative(
            store,
            company,
            kind,
            target_invoice_id,
            false,
            apply_date,
            amount,
            target_fn,
            "apply credit note to invoice",
        )?;
        self.ensure_subledger_timeline_non_negative(
            store,
            company,
            kind,
            credit_note_id,
            true,
            apply_date,
            amount,
            cn_fn,
            "apply credit note",
        )?;

        // Query active revaluation deltas at NaiveDate::MAX (matching compute_open_items(NaiveDate::MAX))
        // and forbid backdating before an existing unreversed settlement/CN application whenever FX
        // revaluation clearing is active on either the target invoice or the credit note.
        let active_revals = self.active_revaluation_deltas(store, company, NaiveDate::MAX)?;
        let active_reval_target = active_revals
            .get(&(kind, target_invoice_id.to_string()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let active_reval_cn = active_revals
            .get(&(kind, credit_note_id.to_string()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (latest_settle_date, any_reval_cleared, latest_target_rev_date) = self
            .latest_unreversed_settlement_info(store, company, kind, target_invoice_id)?;
        if let Some(latest_rev) = latest_target_rev_date
            && apply_date < latest_rev
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate credit note application on '{target_invoice_id}' to {apply_date} before reversal date {latest_rev} of a prior reversed settlement or credit-note application"
            )));
        }
        if (!active_reval_target.is_zero() || any_reval_cleared)
            && let Some(latest) = latest_settle_date
            && apply_date < latest
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate credit note application on '{target_invoice_id}' to {apply_date} before existing unreversed settlement on {latest} while FX revaluation clearing is active"
            )));
        }
        let (latest_cn_date, any_cn_reval_cleared, latest_cn_rev_date) =
            self.latest_unreversed_settlement_info(store, company, kind, credit_note_id)?;
        if let Some(latest_rev) = latest_cn_rev_date
            && apply_date < latest_rev
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate credit note application on '{credit_note_id}' to {apply_date} before reversal date {latest_rev} of a prior reversed credit-note application"
            )));
        }
        if (!active_reval_cn.is_zero() || any_cn_reval_cleared)
            && let Some(latest) = latest_cn_date
            && apply_date < latest
        {
            return Err(ErpError::Validation(format!(
                "cannot backdate credit note application on '{credit_note_id}' to {apply_date} before existing unreversed application on {latest} while FX revaluation clearing is active"
            )));
        }
        let target_reval_cleared = if active_reval_target.is_zero() {
            Decimal::ZERO
        } else if amount == target.open_amount {
            active_reval_target
        } else {
            let num = active_reval_target.checked_mul(amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application revaluation clearing overflow on '{target_invoice_id}'"
                ))
            })?;
            let frac = num.checked_div(target.open_amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application revaluation division overflow on '{target_invoice_id}'"
                ))
            })?;
            round_ccy(frac, fn_ccy)
        };
        let cn_reval_cleared = if active_reval_cn.is_zero() {
            Decimal::ZERO
        } else if amount == cn_avail {
            active_reval_cn
        } else {
            let num = active_reval_cn.checked_mul(amount).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application revaluation clearing overflow on '{credit_note_id}'"
                ))
            })?;
            let frac = num.checked_div(cn_avail).ok_or_else(|| {
                ErpError::Validation(format!(
                    "credit note application revaluation division overflow on '{credit_note_id}'"
                ))
            })?;
            round_ccy(frac, fn_ccy)
        };

        let net_reval_cleared = target_reval_cleared
            .checked_add(cn_reval_cleared)
            .ok_or_else(|| {
                ErpError::Validation(
                    "credit note application net revaluation delta numeric overflow".into(),
                )
            })?;
        let (control_debit_delta, reval_debit_6110, realized_credit_6100) = match kind {
            SubledgerKind::Ar => {
                let fx_diff = cn_fn.checked_sub(target_fn).ok_or_else(|| {
                    ErpError::Validation(
                        "AR credit note application FX difference numeric overflow".into(),
                    )
                })?;
                let ctrl = fx_diff.checked_sub(net_reval_cleared).ok_or_else(|| {
                    ErpError::Validation(
                        "AR credit note application control delta numeric overflow".into(),
                    )
                })?;
                (ctrl, net_reval_cleared, fx_diff)
            }
            SubledgerKind::Ap => {
                let fx_diff = target_fn.checked_sub(cn_fn).ok_or_else(|| {
                    ErpError::Validation(
                        "AP credit note application FX difference numeric overflow".into(),
                    )
                })?;
                let ctrl = fx_diff.checked_add(net_reval_cleared).ok_or_else(|| {
                    ErpError::Validation(
                        "AP credit note application control delta numeric overflow".into(),
                    )
                })?;
                (ctrl, -net_reval_cleared, fx_diff)
            }
        };

        let mut gl_lines = Vec::new();
        if !control_debit_delta.is_zero() {
            gl_lines.push(
                make_line(
                    target.control_account.clone(),
                    control_debit_delta > Decimal::ZERO,
                    Decimal::ZERO,
                    cn.currency,
                    control_debit_delta.abs(),
                    fn_ccy,
                    format!(
                        "FX clearing adjustment applying credit note {credit_note_id} to {target_invoice_id}"
                    ),
                )
                .with_partner(target.partner_company.clone()),
            );
        }
        if !reval_debit_6110.is_zero() {
            gl_lines.push(make_line(
                self.coa.resolve_fx_unrealized_account(),
                reval_debit_6110 > Decimal::ZERO,
                Decimal::ZERO,
                cn.currency,
                reval_debit_6110.abs(),
                fn_ccy,
                format!(
                    "Reclassify unrealized FX revaluation applying credit note {credit_note_id} to {target_invoice_id}"
                ),
            ));
        }
        if !realized_credit_6100.is_zero() {
            gl_lines.push(make_line(
                self.coa.resolve_fx_realized_account(),
                realized_credit_6100 < Decimal::ZERO,
                Decimal::ZERO,
                cn.currency,
                realized_credit_6100.abs(),
                fn_ccy,
                format!(
                    "Realized FX difference applying credit note {credit_note_id} to {target_invoice_id}"
                ),
            ));
        }

        let app_id = format!("CN-APP-{credit_note_id}-{target_invoice_id}-{}", EventId::now());
        let je_id = if gl_lines.is_empty() {
            None
        } else {
            Some(format!("CN-FX-{app_id}"))
        };
        let payload = CreditNoteAppliedPayload {
            application_id: app_id.clone(),
            credit_note_id: credit_note_id.to_string(),
            target_invoice_id: target_invoice_id.to_string(),
            journal_entry_id: je_id.clone(),
            apply_date,
            currency: cn.currency,
            functional_currency: fn_ccy,
            amount,
            functional_amount: target_fn,
            target_functional_amount: Some(target_fn),
            credit_note_functional_amount: Some(cn_fn),
            revaluation_delta_cleared: target_reval_cleared,
            credit_note_revaluation_delta_cleared: cn_reval_cleared,
        };
        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            agg_type,
            target_invoice_id,
            ev_type,
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(date_to_utc(apply_date));
        let ev_id = ev.id;

        // The application carries the amounts. Its link on the credit stream also
        // invalidates a concurrent application to a different invoice.
        let mut used = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            agg_type,
            credit_note_id,
            used_type,
            serde_json::json!({ "application_id": app_id, "target_invoice_id": target_invoice_id }),
        )
        .with_occurred_at(ev.occurred_at);
        used.causation_id = Some(ev_id);
        let events = vec![ev, used];
        let events = if let Some(entry_id) = je_id {
            let entry = JournalEntry {
                id: entry_id,
                company: company.clone(),
                posting_date: apply_date,
                document_date: apply_date,
                period: FiscalPeriod::from_date(apply_date),
                reference: format!("{credit_note_id}->{target_invoice_id}"),
                source_event_id: None,
                reverses_entry_id: None,
                lines: gl_lines,
                posted_by: actor.id.clone(),
            };
            self.prepare_journal_checked(store, actor, entry, events)?.1
        } else {
            events
        };
        versions.append(store, &events)?;
        Ok(ev_id)
    }

    /// Guard called by `FinanceEngine::reverse_journal_event` so AP/AR invoice, credit-note,
    /// and `fx.revalued` journals cannot be reversed while dependent unreversed settlements,
    /// credit-note applications, or FX revaluations would diverge or double-clear GL `1200`/`2100`/`6110`.
    pub(crate) fn ensure_subledger_invoice_reversible(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        journal_entry_id: &str,
        reversal_date: NaiveDate,
    ) -> ErpResult<()> {
        self.ensure_fx_revaluation_reversible(store, company, journal_entry_id, reversal_date)?;
        let reversed_all = self.reversed_entry_ids_as_of(store, company, NaiveDate::MAX)?;
        let reversed_as_of = self.reversed_entry_ids_as_of(store, company, reversal_date)?;
        for (kind, agg, inv_ev, settle_ev, cn_ev) in [
            (
                SubledgerKind::Ap,
                "ap",
                "ap.invoice_posted",
                "ap.payment_posted",
                "ap.credit_note_applied",
            ),
            (
                SubledgerKind::Ar,
                "ar",
                "ar.invoice_posted",
                "ar.receipt_posted",
                "ar.credit_note_applied",
            ),
        ] {
            let events = store.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                ..Default::default()
            })?;
            let mut matched_invoice: Option<SubledgerInvoicePayload> = None;
            let mut matched_settlement: Option<SubledgerSettlementPayload> = None;
            let mut matched_cn_app: Option<CreditNoteAppliedPayload> = None;
            let mut settlements: Vec<SubledgerSettlementPayload> = Vec::new();
            let mut cn_apps: Vec<CreditNoteAppliedPayload> = Vec::new();
            for ev in events {
                if ev.event_type == inv_ev {
                    let p: SubledgerInvoicePayload = serde_json::from_value(ev.payload)?;
                    if p.journal_entry_id == journal_entry_id {
                        matched_invoice = Some(p);
                    }
                } else if ev.event_type == settle_ev || ev.event_type == "ar.credit_note_refunded" {
                    let s: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                    if s.journal_entry_id == journal_entry_id {
                        matched_settlement = Some(s.clone());
                    }
                    settlements.push(s);
                } else if ev.event_type == cn_ev {
                    let app: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                    if app.journal_entry_id.as_deref() == Some(journal_entry_id) {
                        matched_cn_app = Some(app.clone());
                    }
                    cn_apps.push(app);
                }
            }
            if let Some(s) = matched_settlement {
                self.ensure_no_fx_revaluation_on_or_after(
                    store,
                    company,
                    kind,
                    &s.invoice_id,
                    reversal_date,
                    "reverse settlement journal",
                )?;
            }
            if let Some(app) = matched_cn_app {
                self.ensure_no_fx_revaluation_on_or_after(
                    store,
                    company,
                    kind,
                    &app.target_invoice_id,
                    reversal_date,
                    "reverse credit-note application journal",
                )?;
                self.ensure_no_fx_revaluation_on_or_after(
                    store,
                    company,
                    kind,
                    &app.credit_note_id,
                    reversal_date,
                    "reverse credit-note application journal",
                )?;
            }
            let Some(inv) = matched_invoice else {
                continue;
            };

            let active_settlements: Vec<&str> = settlements
                .iter()
                .filter(|s| {
                    s.invoice_id == inv.invoice_id
                        && (!reversed_all.contains(&s.journal_entry_id)
                            || !reversed_as_of.contains(&s.journal_entry_id))
                })
                .map(|s| s.settlement_id.as_str())
                .collect();
            if !active_settlements.is_empty() {
                return Err(ErpError::Validation(format!(
                    "cannot reverse {agg} invoice journal '{journal_entry_id}' (invoice '{}') on {reversal_date} while settlements are not reversed on or before {reversal_date} ({}); reverse settlements on or before {reversal_date} first",
                    inv.invoice_id,
                    active_settlements.join(", ")
                )));
            }

            let active_cn_apps: Vec<&str> = cn_apps
                .iter()
                .filter(|app| {
                    (app.target_invoice_id == inv.invoice_id
                        || app.credit_note_id == inv.invoice_id)
                        && !app.journal_entry_id.as_ref().is_some_and(|je| {
                            reversed_all.contains(je) && reversed_as_of.contains(je)
                        })
                })
                .map(|app| app.application_id.as_str())
                .collect();
            if !active_cn_apps.is_empty() {
                return Err(ErpError::Validation(format!(
                    "cannot reverse {agg} invoice journal '{journal_entry_id}' (invoice '{}') on {reversal_date} while credit-note applications are not reversed on or before {reversal_date} ({})",
                    inv.invoice_id,
                    active_cn_apps.join(", ")
                )));
            }

            self.ensure_no_blocking_fx_revaluation(
                store,
                company,
                kind,
                &inv.invoice_id,
                reversal_date,
                "reverse invoice journal",
            )?;

            let active_reval = self
                .active_revaluation_deltas(store, company, NaiveDate::MAX)?
                .get(&(kind, inv.invoice_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let active_reval_as_of = self
                .active_revaluation_deltas(store, company, reversal_date)?
                .get(&(kind, inv.invoice_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            if !active_reval.is_zero() || !active_reval_as_of.is_zero() {
                let delta = if !active_reval.is_zero() {
                    active_reval
                } else {
                    active_reval_as_of
                };
                return Err(ErpError::Validation(format!(
                    "cannot reverse {agg} invoice journal '{journal_entry_id}' (invoice '{}') while active unreversed FX revaluation delta ({delta}) exists; reverse the FX revaluation first",
                    inv.invoice_id
                )));
            }
        }
        Ok(())
    }

    /// Simulates the full date-ordered open-balance timeline for `invoice_id` (or credit note)
    /// with a candidate reduction of `(delta_tx, delta_fn)` on `op_date` and rejects if the
    /// open balance would drop below zero at `op_date` or any subsequent event date.
    #[allow(clippy::too_many_arguments)]
    fn ensure_subledger_timeline_non_negative(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        invoice_id: &str,
        is_credit_note: bool,
        op_date: NaiveDate,
        delta_tx: Decimal,
        delta_fn: Decimal,
        action: &str,
    ) -> ErpResult<()> {
        let (agg_type, inv_event, settle_event, cn_apply_event) = match kind {
            SubledgerKind::Ap => (
                "ap",
                "ap.invoice_posted",
                "ap.payment_posted",
                "ap.credit_note_applied",
            ),
            SubledgerKind::Ar => (
                "ar",
                "ar.invoice_posted",
                "ar.receipt_posted",
                "ar.credit_note_applied",
            ),
        };
        let rev_dates = self.reversed_entry_dates(store, company)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(agg_type.to_string()),
            ..Default::default()
        })?;

        let mut timeline: BTreeMap<NaiveDate, (Decimal, Decimal)> = BTreeMap::new();
        let add_delta = |map: &mut BTreeMap<NaiveDate, (Decimal, Decimal)>,
                         date: NaiveDate,
                         d_tx: Decimal,
                         d_fn: Decimal|
         -> ErpResult<()> {
            let entry = map.entry(date).or_insert((Decimal::ZERO, Decimal::ZERO));
            entry.0 = entry.0.checked_add(d_tx).ok_or_else(|| {
                ErpError::Validation("subledger timeline tx amount overflow".into())
            })?;
            entry.1 = entry.1.checked_add(d_fn).ok_or_else(|| {
                ErpError::Validation("subledger timeline functional amount overflow".into())
            })?;
            Ok(())
        };

        for ev in events {
            if ev.event_type == inv_event {
                let p: SubledgerInvoicePayload = serde_json::from_value(ev.payload)?;
                if p.invoice_id == invoice_id
                    && (p.kind == InvoiceKind::CreditNote) == is_credit_note
                {
                    add_delta(&mut timeline, p.posting_date, p.grand_total, p.functional_grand_total)?;
                    if let Some(&rdate) = rev_dates.get(&p.journal_entry_id) {
                        add_delta(&mut timeline, rdate, -p.grand_total, -p.functional_grand_total)?;
                    }
                }
            } else if (!is_credit_note && ev.event_type == settle_event)
                || (is_credit_note && ev.event_type == "ar.credit_note_refunded")
            {
                let p: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if p.invoice_id == invoice_id {
                    add_delta(&mut timeline, p.settlement_date, -p.amount, -p.booked_functional_amount)?;
                    if let Some(&rdate) = rev_dates.get(&p.journal_entry_id) {
                        add_delta(&mut timeline, rdate, p.amount, p.booked_functional_amount)?;
                    }
                }
            } else if ev.event_type == cn_apply_event {
                let p: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                let matches = if is_credit_note {
                    p.credit_note_id == invoice_id
                } else {
                    p.target_invoice_id == invoice_id
                };
                if matches {
                    let fn_amt = if is_credit_note {
                        p.credit_note_functional_amount.unwrap_or(p.functional_amount)
                    } else {
                        p.target_functional_amount.unwrap_or(p.functional_amount)
                    };
                    add_delta(&mut timeline, p.apply_date, -p.amount, -fn_amt)?;
                    if let Some(&rdate) = p
                        .journal_entry_id
                        .as_ref()
                        .and_then(|je| rev_dates.get(je))
                    {
                        add_delta(&mut timeline, rdate, p.amount, fn_amt)?;
                    }
                }
            }
        }

        add_delta(&mut timeline, op_date, -delta_tx, -delta_fn)?;

        let mut running_tx = Decimal::ZERO;
        let mut running_fn = Decimal::ZERO;
        for (date, (d_tx, d_fn)) in timeline {
            running_tx = running_tx.checked_add(d_tx).ok_or_else(|| {
                ErpError::Validation("subledger running tx balance overflow".into())
            })?;
            running_fn = running_fn.checked_add(d_fn).ok_or_else(|| {
                ErpError::Validation("subledger running functional balance overflow".into())
            })?;
            if running_tx < Decimal::ZERO || running_fn < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "cannot {action} on '{invoice_id}' dated {op_date}: open balance would become negative ({running_tx} tx / {running_fn} fn) as of {date} (a prior settlement or reversal is still active on that date)"
                )));
            }
        }
        Ok(())
    }

    fn compute_open_items(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        as_of: NaiveDate,
    ) -> ErpResult<Vec<OpenItem>> {
        self.project_items(store, company, kind, as_of, None)
    }

    fn project_items(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        as_of: NaiveDate,
        mut activity: Option<&mut BTreeMap<String, Vec<ReceivableActivity>>>,
    ) -> ErpResult<Vec<OpenItem>> {
        let (agg_type, inv_event, settle_event, cn_apply_event) = match kind {
            SubledgerKind::Ap => (
                "ap",
                "ap.invoice_posted",
                "ap.payment_posted",
                "ap.credit_note_applied",
            ),
            SubledgerKind::Ar => (
                "ar",
                "ar.invoice_posted",
                "ar.receipt_posted",
                "ar.credit_note_applied",
            ),
        };

        let reversed_jes = self.reversed_entry_ids_as_of(store, company, as_of)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(agg_type.to_string()),
            ..Default::default()
        })?;

        let mut invoices: BTreeMap<String, SubledgerInvoicePayload> = BTreeMap::new();
        let mut credit_notes: BTreeMap<String, SubledgerInvoicePayload> = BTreeMap::new();
        let mut settlements: BTreeMap<String, Vec<SubledgerSettlementPayload>> = BTreeMap::new();
        let mut cn_refunds: BTreeMap<String, Vec<SubledgerSettlementPayload>> = BTreeMap::new();
        let mut cn_applications: Vec<CreditNoteAppliedPayload> = Vec::new();
        let cn_refund_event = match kind {
            SubledgerKind::Ap => "ap.credit_note_refunded",
            SubledgerKind::Ar => "ar.credit_note_refunded",
        };

        for ev in events {
            if ev.event_type == inv_event {
                let p: SubledgerInvoicePayload = serde_json::from_value(ev.payload)?;
                if p.posting_date <= as_of && !reversed_jes.contains(&p.journal_entry_id) {
                    if p.kind == InvoiceKind::CreditNote {
                        credit_notes.insert(p.invoice_id.clone(), p);
                    } else {
                        invoices.insert(p.invoice_id.clone(), p);
                    }
                }
            } else if ev.event_type == settle_event {
                let p: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if p.settlement_date <= as_of && !reversed_jes.contains(&p.journal_entry_id) {
                    settlements.entry(p.invoice_id.clone()).or_default().push(p);
                }
            } else if ev.event_type == cn_refund_event {
                let p: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if p.settlement_date <= as_of && !reversed_jes.contains(&p.journal_entry_id) {
                    cn_refunds.entry(p.invoice_id.clone()).or_default().push(p);
                }
            } else if ev.event_type == cn_apply_event {
                let p: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                if p.apply_date <= as_of
                    && !p
                        .journal_entry_id
                        .as_ref()
                        .is_some_and(|je| reversed_jes.contains(je))
                {
                    cn_applications.push(p);
                }
            }
        }

        let mut applied_to_target: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
        let mut applied_from_cn: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
        for app in cn_applications {
            if credit_notes.contains_key(&app.credit_note_id)
                && invoices.contains_key(&app.target_invoice_id)
            {
                if let Some(history) = activity.as_deref_mut() {
                    history.entry(app.target_invoice_id.clone()).or_default().push(ReceivableActivity {
                        kind: ReceivableAction::Credit,
                        date: app.apply_date,
                        reference: app.credit_note_id.clone(),
                        amount: app.amount,
                    });
                    history.entry(app.credit_note_id.clone()).or_default().push(ReceivableActivity {
                        kind: ReceivableAction::AppliedTo,
                        date: app.apply_date,
                        reference: app.target_invoice_id.clone(),
                        amount: app.amount,
                    });
                }
                let target_fn = app.target_functional_amount.unwrap_or(app.functional_amount);
                let cn_fn = app
                    .credit_note_functional_amount
                    .unwrap_or(app.functional_amount);

                let t = applied_to_target
                    .entry(app.target_invoice_id)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                t.0 = t.0.checked_add(app.amount).ok_or_else(|| {
                    ErpError::Validation("subledger credit-note applied amount overflow".into())
                })?;
                t.1 = t.1.checked_add(target_fn).ok_or_else(|| {
                    ErpError::Validation(
                        "subledger credit-note applied functional amount overflow".into(),
                    )
                })?;

                let c = applied_from_cn
                    .entry(app.credit_note_id)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                c.0 = c.0.checked_add(app.amount).ok_or_else(|| {
                    ErpError::Validation("subledger credit-note usage amount overflow".into())
                })?;
                c.1 = c.1.checked_add(cn_fn).ok_or_else(|| {
                    ErpError::Validation(
                        "subledger credit-note usage functional amount overflow".into(),
                    )
                })?;
            }
        }

        let mut open = Vec::new();
        for (inv_id, inv) in invoices {
            let mut open_amt = inv.grand_total;
            let mut open_fn = inv.functional_grand_total;
            if let Some(list) = settlements.get(&inv_id) {
                for s in list {
                    if let Some(history) = activity.as_deref_mut() {
                        history.entry(inv_id.clone()).or_default().push(ReceivableActivity {
                            kind: ReceivableAction::Payment,
                            date: s.settlement_date,
                            reference: s.settlement_id.clone(),
                            amount: s.amount,
                        });
                    }
                    open_amt = open_amt.checked_sub(s.amount).ok_or_else(|| {
                        ErpError::Validation("subledger open amount numeric overflow".into())
                    })?;
                    open_fn = open_fn.checked_sub(s.booked_functional_amount).ok_or_else(|| {
                        ErpError::Validation(
                            "subledger open functional amount numeric overflow".into(),
                        )
                    })?;
                }
            }
            if let Some((cn_amt, cn_fn)) = applied_to_target.get(&inv_id) {
                open_amt = open_amt.checked_sub(*cn_amt).ok_or_else(|| {
                    ErpError::Validation("subledger open amount numeric overflow".into())
                })?;
                open_fn = open_fn.checked_sub(*cn_fn).ok_or_else(|| {
                    ErpError::Validation(
                        "subledger open functional amount numeric overflow".into(),
                    )
                })?;
            }
            if activity.is_some() || !open_amt.is_zero() || !open_fn.is_zero() {
                let days_past_due = if inv.purchase.as_ref().is_some_and(|p| p.due_date.is_none()) {
                    0
                } else {
                    (as_of - inv.due_date).num_days().max(0)
                };
                open.push(OpenItem {
                    subledger: kind,
                    invoice_id: inv.invoice_id,
                    purchase: inv.purchase,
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

        // Include unapplied Credit Notes as negative open items so subledger totals & AgingReport
        // reconcile with GL 1200/2100 control accounts.
        for (cn_id, cn) in credit_notes {
            let (mut used_amt, mut used_fn) = applied_from_cn
                .get(&cn_id)
                .copied()
                .unwrap_or((Decimal::ZERO, Decimal::ZERO));
            if let Some(refunds) = cn_refunds.get(&cn_id) {
                for r in refunds {
                    if let Some(history) = activity.as_deref_mut() {
                        history.entry(cn_id.clone()).or_default().push(ReceivableActivity {
                            kind: ReceivableAction::Refund,
                            date: r.settlement_date,
                            reference: r.settlement_id.clone(),
                            amount: r.amount,
                        });
                    }
                    used_amt = used_amt.checked_add(r.amount).ok_or_else(|| {
                        ErpError::Validation("subledger credit-note refund amount overflow".into())
                    })?;
                    used_fn = used_fn.checked_add(r.booked_functional_amount).ok_or_else(|| {
                        ErpError::Validation(
                            "subledger credit-note refund functional amount overflow".into(),
                        )
                    })?;
                }
            }
            let remaining_amt = cn.grand_total.checked_sub(used_amt).ok_or_else(|| {
                ErpError::Validation("subledger credit-note remaining amount overflow".into())
            })?;
            let remaining_fn = cn
                .functional_grand_total
                .checked_sub(used_fn)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "subledger credit-note remaining functional amount overflow".into(),
                    )
                })?;
            if activity.is_some() || !remaining_amt.is_zero() || !remaining_fn.is_zero() {
                open.push(OpenItem {
                    subledger: kind,
                    invoice_id: cn.invoice_id,
                    purchase: cn.purchase,
                    journal_entry_id: cn.journal_entry_id,
                    company: company.clone(),
                    counterparty_name: cn.counterparty_name,
                    counterparty_tax_id: cn.counterparty_tax_id,
                    partner_company: cn.partner_company,
                    control_account: cn.control_account,
                    issue_date: cn.posting_date,
                    due_date: cn.due_date,
                    currency: cn.currency,
                    functional_currency: cn.functional_currency,
                    booking_fx_rate: cn.booking_fx_rate,
                    original_amount: -cn.grand_total,
                    original_functional_amount: -cn.functional_grand_total,
                    open_amount: -remaining_amt,
                    open_functional_amount: -remaining_fn,
                    days_past_due: 0,
                    bucket: AgingBucket::Current,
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
            let bucket = match item.bucket {
                AgingBucket::Current => &mut current,
                AgingBucket::Days1To30 => &mut days_1_30,
                AgingBucket::Days31To60 => &mut days_31_60,
                AgingBucket::Days61To90 => &mut days_61_90,
                AgingBucket::Days90Plus => &mut days_90_plus,
            };
            *bucket = bucket
                .checked_add(item.open_functional_amount)
                .ok_or_else(|| {
                    ErpError::Validation("aging report bucket total numeric overflow".into())
                })?;
        }
        let total = current
            .checked_add(days_1_30)
            .and_then(|v| v.checked_add(days_31_60))
            .and_then(|v| v.checked_add(days_61_90))
            .and_then(|v| v.checked_add(days_90_plus))
            .ok_or_else(|| ErpError::Validation("aging report total numeric overflow".into()))?;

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

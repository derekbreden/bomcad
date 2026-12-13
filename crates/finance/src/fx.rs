use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventStore, FiscalPeriod, FxTable, JournalEntry, JournalLine,
    Permission,
};

use crate::gl::{date_to_utc, FinanceEngine, PostedJournal};
use crate::subledger::{CreditNoteAppliedPayload, SubledgerKind, SubledgerSettlementPayload};

/// Individual open foreign-currency AP/AR item revalued at period-end closing rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevaluedItemDetail {
    pub subledger: SubledgerKind,
    pub invoice_id: String,
    pub control_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    pub foreign_currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_foreign_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub carrying_functional_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub closing_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub revalued_functional_amount: Decimal,
    /// Change in functional carrying value (`revalued - carrying`).
    #[serde(with = "rust_decimal::serde::str")]
    pub balance_delta: Decimal,
    /// Positive = unrealized FX gain (credit `6110`); negative = unrealized FX loss (debit `6110`).
    #[serde(with = "rust_decimal::serde::str")]
    pub unrealized_gain_loss: Decimal,
}

/// Output of period-end foreign-currency balance revaluation (`FAGL_FCV` equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxRevaluationResult {
    pub company: CompanyCode,
    pub period_end: NaiveDate,
    pub functional_currency: Currency,
    pub items: Vec<RevaluedItemDetail>,
    /// Positive = net unrealized FX gain; negative = net unrealized FX loss.
    #[serde(with = "rust_decimal::serde::str")]
    pub net_unrealized_gain_loss: Decimal,
    pub revaluation_journal: Option<PostedJournal>,
    pub reversal_journal: Option<PostedJournal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FxRevaluedEventPayload {
    pub company: CompanyCode,
    pub period_end: NaiveDate,
    pub journal_entry_id: String,
    pub reversal_date: Option<NaiveDate>,
    pub items: Vec<RevaluedItemDetail>,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_unrealized_gain_loss: Decimal,
}

/// Computes the time-weighted daily average FX rate (`1 from_ccy = rate * to_ccy`) over `[from, to]`
/// using O(K) change-point intervals over `fx_table` so arbitrary date ranges including
/// `NaiveDate::MAX` never overflow or iterate day-by-day.
pub fn period_average_fx_rate(
    fx_table: &FxTable,
    from_ccy: Currency,
    to_ccy: Currency,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Decimal> {
    if from_ccy == to_ccy {
        return Ok(Decimal::ONE);
    }
    if to < from {
        return Err(ErpError::Validation(format!(
            "FX average range invalid: end date {to} precedes start date {from}"
        )));
    }

    let change_dates = fx_table.change_dates(from, to);
    let mut sum = Decimal::ZERO;
    let mut count: i64 = 0;

    let mut seg_start = from;
    for next_change in change_dates {
        let days = (next_change - seg_start).num_days();
        if days > 0 {
            if let Ok(r) = fx_table.rate(from_ccy, to_ccy, seg_start) {
                let weighted = r.checked_mul(Decimal::from(days)).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FX average weighted rate numeric overflow for {from_ccy}->{to_ccy} on {seg_start}"
                    ))
                })?;
                sum = sum.checked_add(weighted).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FX average weighted sum numeric overflow for {from_ccy}->{to_ccy}"
                    ))
                })?;
                count = count.checked_add(days).ok_or_else(|| {
                    ErpError::Validation("FX average total day count overflow".into())
                })?;
            }
        }
        seg_start = next_change;
    }

    // Final inclusive segment [seg_start, to]
    let final_days = (to - seg_start)
        .num_days()
        .checked_add(1)
        .ok_or_else(|| ErpError::Validation("FX average date span overflow".into()))?;
    if final_days > 0 {
        if let Ok(r) = fx_table.rate(from_ccy, to_ccy, seg_start) {
            let weighted = r.checked_mul(Decimal::from(final_days)).ok_or_else(|| {
                ErpError::Validation(format!(
                    "FX average weighted rate numeric overflow for {from_ccy}->{to_ccy} on {seg_start}"
                ))
            })?;
            sum = sum.checked_add(weighted).ok_or_else(|| {
                ErpError::Validation(format!(
                    "FX average weighted sum numeric overflow for {from_ccy}->{to_ccy}"
                ))
            })?;
            count = count.checked_add(final_days).ok_or_else(|| {
                ErpError::Validation("FX average total day count overflow".into())
            })?;
        }
    }

    if count == 0 {
        return fx_table.rate(from_ccy, to_ccy, to);
    }
    let avg = sum.checked_div(Decimal::from(count)).ok_or_else(|| {
        ErpError::Validation(format!(
            "FX average division numeric overflow for {from_ccy}->{to_ccy}"
        ))
    })?;
    Ok(avg.round_dp_with_strategy(8, RoundingStrategy::MidpointNearestEven))
}

impl FinanceEngine {
    /// Revalues all open foreign-currency AR & AP items as of `period_end` using closing rates
    /// from `fx_table`, posting balanced `FX_UNREALIZED_GAIN_LOSS` (`6110`) entries and optionally
    /// posting an automatic next-period reversal on `period_end + 1 day`.
    pub fn revalue_foreign_balances(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period_end: NaiveDate,
        fx_table: &FxTable,
        auto_reverse_next_period: bool,
    ) -> ErpResult<FxRevaluationResult> {
        Authorizer::check(actor, Permission::PostJournal, company, None)?;
        self.validate_entry_period_writable(
            store,
            actor,
            company,
            FiscalPeriod::from_date(period_end),
            period_end,
        )?;

        let mut open_items = self.open_ar_items(store, company, period_end)?;
        open_items.extend(self.open_ap_items(store, company, period_end)?);

        // Compute any prior unreversed FX revaluation adjustments active as of `period_end`.
        let prior_deltas = self.active_revaluation_deltas(store, company, period_end)?;

        let mut functional_currency = Currency::USD;
        let mut details = Vec::new();
        let mut lines = Vec::new();
        let mut net_unrealized_gain_loss = Decimal::ZERO;

        for item in open_items {
            functional_currency = item.functional_currency;
            if item.currency == item.functional_currency || item.open_amount.is_zero() {
                continue;
            }
            let closing_rate =
                fx_table.rate(item.currency, item.functional_currency, period_end)?;
            let prior_delta = prior_deltas
                .get(&(item.subledger, item.invoice_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let carrying_fn = item
                .open_functional_amount
                .checked_add(prior_delta)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FX revaluation carrying balance numeric overflow for '{}'",
                        item.invoice_id
                    ))
                })?;
            let revalued_fn = item
                .open_amount
                .checked_mul(closing_rate)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FX revaluation amount numeric overflow for '{}' ({} * {})",
                        item.invoice_id, item.open_amount, closing_rate
                    ))
                })?
                .round_dp_with_strategy(
                    item.functional_currency.minor_units(),
                    RoundingStrategy::MidpointNearestEven,
                );
            let balance_delta = revalued_fn.checked_sub(carrying_fn).ok_or_else(|| {
                ErpError::Validation(format!(
                    "FX revaluation delta numeric overflow for '{}'",
                    item.invoice_id
                ))
            })?;
            if balance_delta.is_zero() {
                continue;
            }

            let unrealized_gain_loss = match item.subledger {
                SubledgerKind::Ar => balance_delta,  // Asset up => Gain
                SubledgerKind::Ap => -balance_delta, // Liability up => Loss
            };
            net_unrealized_gain_loss = net_unrealized_gain_loss
                .checked_add(unrealized_gain_loss)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "FX revaluation net unrealized gain/loss numeric overflow".into(),
                    )
                })?;

            let abs_delta = balance_delta.abs();
            let (debit_control, memo_dir) = match (item.subledger, balance_delta > Decimal::ZERO) {
                (SubledgerKind::Ar, true) => (true, "gain"),
                (SubledgerKind::Ar, false) => (false, "loss"),
                (SubledgerKind::Ap, true) => (false, "loss"),
                (SubledgerKind::Ap, false) => (true, "gain"),
            };

            let control_line = JournalLine {
                account: item.control_account.clone(),
                debit: Decimal::ZERO,
                credit: Decimal::ZERO,
                currency: item.currency,
                functional_debit: if debit_control { abs_delta } else { Decimal::ZERO },
                functional_credit: if debit_control { Decimal::ZERO } else { abs_delta },
                functional_currency: item.functional_currency,
                cost_center: None,
                wbs: None,
                partner_company: item.partner_company.clone(),
                part_id: None,
                lot_id: None,
                dimensions: None,
                memo: format!(
                    "Period-end FX revaluation ({memo_dir}) for {} {}",
                    item.invoice_id, item.currency
                ),
            };
            let fx_line = JournalLine {
                account: AccountCode::from(accounts::FX_UNREALIZED_GAIN_LOSS),
                debit: Decimal::ZERO,
                credit: Decimal::ZERO,
                currency: item.currency,
                functional_debit: if debit_control { Decimal::ZERO } else { abs_delta },
                functional_credit: if debit_control { abs_delta } else { Decimal::ZERO },
                functional_currency: item.functional_currency,
                cost_center: None,
                wbs: None,
                partner_company: None,
                part_id: None,
                lot_id: None,
                dimensions: None,
                memo: format!(
                    "Unrealized FX {memo_dir} on {} at rate {closing_rate}",
                    item.invoice_id
                ),
            };
            lines.push(control_line);
            lines.push(fx_line);

            details.push(RevaluedItemDetail {
                subledger: item.subledger,
                invoice_id: item.invoice_id,
                control_account: item.control_account,
                partner_company: item.partner_company,
                foreign_currency: item.currency,
                functional_currency: item.functional_currency,
                open_foreign_amount: item.open_amount,
                carrying_functional_amount: carrying_fn,
                closing_rate,
                revalued_functional_amount: revalued_fn,
                balance_delta,
                unrealized_gain_loss,
            });
        }

        if lines.is_empty() {
            return Ok(FxRevaluationResult {
                company: company.clone(),
                period_end,
                functional_currency,
                items: details,
                net_unrealized_gain_loss: Decimal::ZERO,
                revaluation_journal: None,
                reversal_journal: None,
            });
        }

        let reval_id = format!("FX-REVAL-{}-{}", company, period_end.format("%Y%m%d"));
        let entry = JournalEntry {
            id: reval_id.clone(),
            company: company.clone(),
            posting_date: period_end,
            document_date: period_end,
            period: FiscalPeriod::from_date(period_end),
            reference: format!("FX-REVAL-{}", period_end.format("%Y-%m")),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let reversal_date = if auto_reverse_next_period {
            let rev_date = period_end
                .succ_opt()
                .ok_or_else(|| ErpError::Validation("invalid period_end date".into()))?;
            self.validate_entry_period_writable(
                store,
                actor,
                company,
                FiscalPeriod::from_date(rev_date),
                rev_date,
            )?;
            Some(rev_date)
        } else {
            None
        };

        let reval_payload = FxRevaluedEventPayload {
            company: company.clone(),
            period_end,
            journal_entry_id: reval_id.clone(),
            reversal_date,
            items: details.clone(),
            net_unrealized_gain_loss,
        };

        // Validate ALL entries, periods, and settlement/reversibility constraints BEFORE
        // appending anything to `store`, then commit FX-REVAL + fx.revalued (+ auto-reversal)
        // in a single atomic `store.append(&batch)` call.
        self.validate_entry_for_posting(store, &entry, false)?;
        self.validate_entry_period_writable(
            store,
            actor,
            &entry.company,
            entry.period,
            entry.posting_date,
        )?;

        let reversal_entry = if let Some(rev_date) = reversal_date {
            let rev_id = format!("REV-{}", entry.id);
            let reversal = entry.reversal(rev_id, rev_date, &actor.id);
            self.validate_entry_for_posting(store, &reversal, true)?;
            self.validate_entry_period_writable(
                store,
                actor,
                &reversal.company,
                reversal.period,
                reversal.posting_date,
            )?;
            self.validate_fx_revaluation_reversibility_payload(
                store,
                company,
                &reval_payload,
                rev_date,
                false,
            )?;
            Some(reversal)
        } else {
            self.validate_no_post_period_end_activity_for_non_reversing_reval(
                store,
                company,
                &reval_payload,
            )?;
            None
        };

        let je_ev = EventEnvelope::new(
            entry.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "journal",
            &entry.id,
            "journal.posted",
            serde_json::to_value(&entry)?,
        )
        .with_occurred_at(date_to_utc(entry.posting_date));
        let je_event_id = je_ev.id;

        let mut fx_ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "journal",
            &reval_id,
            "fx.revalued",
            serde_json::to_value(&reval_payload)?,
        )
        .with_occurred_at(date_to_utc(period_end));
        fx_ev.causation_id = Some(je_event_id);

        let mut batch = vec![je_ev, fx_ev];
        let reversal_journal = if let Some(reversal) = reversal_entry {
            let rev_ev = EventEnvelope::new(
                reversal.company.clone(),
                None,
                &actor.id,
                &self.writer_id,
                "journal",
                &reversal.id,
                "journal.reversed",
                serde_json::to_value(&reversal)?,
            )
            .with_reverses(je_event_id)
            .with_occurred_at(date_to_utc(reversal.posting_date));
            let rev_event_id = rev_ev.id;
            batch.push(rev_ev);
            Some(PostedJournal {
                event_id: rev_event_id,
                entry: reversal,
            })
        } else {
            None
        };

        store.append(&batch)?;

        let reval_posted = PostedJournal {
            event_id: je_event_id,
            entry,
        };

        Ok(FxRevaluationResult {
            company: company.clone(),
            period_end,
            functional_currency,
            items: details,
            net_unrealized_gain_loss,
            revaluation_journal: Some(reval_posted),
            reversal_journal,
        })
    }

    /// Returns active (unreversed and uncleared) prior FX revaluation functional-currency balance
    /// deltas per open `(SubledgerKind, invoice_id)` as of `as_of`.
    pub fn active_revaluation_deltas(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<BTreeMap<(SubledgerKind, String), Decimal>> {
        let reversed_jes = self.reversed_entry_ids_as_of(store, company, as_of)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;

        let mut deltas: BTreeMap<(SubledgerKind, String), Decimal> = BTreeMap::new();
        for ev in events {
            let p: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            if p.period_end <= as_of && !reversed_jes.contains(&p.journal_entry_id) {
                for item in p.items {
                    let entry = deltas
                        .entry((item.subledger, item.invoice_id))
                        .or_insert(Decimal::ZERO);
                    *entry = entry.checked_add(item.balance_delta).ok_or_else(|| {
                        ErpError::Validation("active FX revaluation delta numeric overflow".into())
                    })?;
                }
            }
        }

        // Subtract revaluation deltas already cleared/reclassified by unreversed settlements.
        for (kind, agg, ev_type) in [
            (SubledgerKind::Ap, "ap", "ap.payment_posted"),
            (SubledgerKind::Ar, "ar", "ar.receipt_posted"),
        ] {
            let settles = store.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                event_type: Some(ev_type.to_string()),
                ..Default::default()
            })?;
            for ev in settles {
                let s: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if s.settlement_date <= as_of
                    && !s.revaluation_delta_cleared.is_zero()
                    && !reversed_jes.contains(&s.journal_entry_id)
                {
                    let entry = deltas.entry((kind, s.invoice_id)).or_insert(Decimal::ZERO);
                    *entry = entry
                        .checked_sub(s.revaluation_delta_cleared)
                        .ok_or_else(|| {
                            ErpError::Validation(
                                "active FX revaluation settlement delta numeric overflow".into(),
                            )
                        })?;
                }
            }
        }

        // Subtract revaluation deltas cleared/reclassified by unreversed credit-note applications.
        for (kind, agg, ev_type) in [
            (SubledgerKind::Ap, "ap", "ap.credit_note_applied"),
            (SubledgerKind::Ar, "ar", "ar.credit_note_applied"),
        ] {
            let apps = store.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                event_type: Some(ev_type.to_string()),
                ..Default::default()
            })?;
            for ev in apps {
                let app: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                if app.apply_date <= as_of
                    && !app
                        .journal_entry_id
                        .as_ref()
                        .is_some_and(|je| reversed_jes.contains(je))
                {
                    if !app.revaluation_delta_cleared.is_zero() {
                        let entry = deltas
                            .entry((kind, app.target_invoice_id))
                            .or_insert(Decimal::ZERO);
                        *entry = entry
                            .checked_sub(app.revaluation_delta_cleared)
                            .ok_or_else(|| {
                                ErpError::Validation(
                                    "active FX revaluation credit-note delta numeric overflow"
                                        .into(),
                                )
                            })?;
                    }
                    if !app.credit_note_revaluation_delta_cleared.is_zero() {
                        let entry = deltas
                            .entry((kind, app.credit_note_id))
                            .or_insert(Decimal::ZERO);
                        *entry = entry
                            .checked_sub(app.credit_note_revaluation_delta_cleared)
                            .ok_or_else(|| {
                                ErpError::Validation(
                                    "active FX revaluation credit-note delta numeric overflow"
                                        .into(),
                                )
                            })?;
                    }
                }
            }
        }
        Ok(deltas)
    }

    /// Guard against settling, applying a credit note, or reversing an invoice on `date` when
    /// any `fx.revalued` event covering `(kind, invoice_id)` with a non-zero delta has not yet
    /// been reversed on or before `date` and either:
    /// - `date <= p.period_end` (on or before the revaluation date), or
    /// - the revaluation is reversed on a later date `rev_date > date` (e.g. an auto-reversed
    ///   revaluation whose reversal has not yet taken effect as of `date`).
    pub(crate) fn ensure_no_blocking_fx_revaluation(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        invoice_id: &str,
        date: NaiveDate,
        action: &str,
    ) -> ErpResult<()> {
        let reversed_as_of = self.reversed_entry_ids_as_of(store, company, date)?;
        let reversed_all = self.reversed_entry_ids_as_of(store, company, NaiveDate::MAX)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;
        for ev in events {
            let p: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            if reversed_as_of.contains(&p.journal_entry_id) {
                continue;
            }
            let covers_invoice = p.items.iter().any(|item| {
                item.subledger == kind
                    && item.invoice_id == invoice_id
                    && !item.balance_delta.is_zero()
            });
            if !covers_invoice {
                continue;
            }
            let reversed_later = reversed_all.contains(&p.journal_entry_id);
            if date <= p.period_end || reversed_later {
                return Err(ErpError::Validation(format!(
                    "cannot {action} for '{invoice_id}' on {date}: FX revaluation '{}' on {} has not been reversed on or before {date}",
                    p.journal_entry_id, p.period_end
                )));
            }
        }
        Ok(())
    }

    /// Rejects reversing a settlement or credit-note application on `date` when any `fx.revalued`
    /// event covering `(kind, invoice_id)` with a non-zero delta on or after `date` has not been
    /// reversed on or before `date`, which would retroactively invalidate the revaluation basis.
    pub(crate) fn ensure_no_fx_revaluation_on_or_after(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        invoice_id: &str,
        date: NaiveDate,
        action: &str,
    ) -> ErpResult<()> {
        let reversed_as_of = self.reversed_entry_ids_as_of(store, company, date)?;
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;
        for ev in events {
            let p: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            if reversed_as_of.contains(&p.journal_entry_id) {
                continue;
            }
            let covers_invoice = p.items.iter().any(|item| {
                item.subledger == kind
                    && item.invoice_id == invoice_id
                    && !item.balance_delta.is_zero()
            });
            if covers_invoice && date <= p.period_end {
                return Err(ErpError::Validation(format!(
                    "cannot {action} for '{invoice_id}' on {date}: FX revaluation '{}' on {} has not been reversed on or before {date}",
                    p.journal_entry_id, p.period_end
                )));
            }
        }
        Ok(())
    }

    /// Returns `(latest_unreversed_date, any_reval_cleared, latest_reversal_date)` across all
    /// settlements and credit-note applications on `(kind, invoice_id)` so backdated settlements
    /// cannot precede later-dated reversals or double-clear active FX revaluation deltas.
    pub(crate) fn latest_unreversed_settlement_info(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        kind: SubledgerKind,
        invoice_id: &str,
    ) -> ErpResult<(Option<NaiveDate>, bool, Option<NaiveDate>)> {
        let rev_dates = self.reversed_entry_dates(store, company)?;
        let (agg, settle_ev, cn_ev) = match kind {
            SubledgerKind::Ap => ("ap", "ap.payment_posted", "ap.credit_note_applied"),
            SubledgerKind::Ar => ("ar", "ar.receipt_posted", "ar.credit_note_applied"),
        };
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(agg.to_string()),
            ..Default::default()
        })?;
        let mut latest: Option<NaiveDate> = None;
        let mut latest_reversal: Option<NaiveDate> = None;
        let mut any_reval_cleared = false;
        for ev in events {
            if ev.event_type == settle_ev {
                let s: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                if s.invoice_id == invoice_id {
                    if let Some(&rev_date) = rev_dates.get(&s.journal_entry_id) {
                        latest_reversal = Some(match latest_reversal {
                            Some(prev) => prev.max(rev_date),
                            None => rev_date,
                        });
                    } else {
                        latest = Some(match latest {
                            Some(prev) => prev.max(s.settlement_date),
                            None => s.settlement_date,
                        });
                        if !s.revaluation_delta_cleared.is_zero() {
                            any_reval_cleared = true;
                        }
                    }
                }
            } else if ev.event_type == cn_ev {
                let app: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                let rev_date = app
                    .journal_entry_id
                    .as_ref()
                    .and_then(|je| rev_dates.get(je).copied());
                if let Some(rdate) = rev_date {
                    if app.target_invoice_id == invoice_id || app.credit_note_id == invoice_id {
                        latest_reversal = Some(match latest_reversal {
                            Some(prev) => prev.max(rdate),
                            None => rdate,
                        });
                    }
                } else {
                    if app.target_invoice_id == invoice_id {
                        latest = Some(match latest {
                            Some(prev) => prev.max(app.apply_date),
                            None => app.apply_date,
                        });
                        if !app.revaluation_delta_cleared.is_zero() {
                            any_reval_cleared = true;
                        }
                    }
                    if app.credit_note_id == invoice_id {
                        latest = Some(match latest {
                            Some(prev) => prev.max(app.apply_date),
                            None => app.apply_date,
                        });
                        if !app.credit_note_revaluation_delta_cleared.is_zero() {
                            any_reval_cleared = true;
                        }
                    }
                }
            }
        }
        Ok((latest, any_reval_cleared, latest_reversal))
    }

    /// Rejects posting a non-reversing (`auto_reverse_next_period == false`) FX revaluation when
    /// any revalued item already has a settlement, credit-note application, or later FX
    /// revaluation after `p.period_end` (or another FX revaluation on `p.period_end`) that is
    /// either unreversed or reversed strictly after its own date (leaving an active window where
    /// the prior activity did not account for this revaluation).
    fn validate_no_post_period_end_activity_for_non_reversing_reval(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        p: &FxRevaluedEventPayload,
    ) -> ErpResult<()> {
        let revalued_items: BTreeSet<(SubledgerKind, String)> = p
            .items
            .iter()
            .filter(|i| !i.balance_delta.is_zero())
            .map(|i| (i.subledger, i.invoice_id.clone()))
            .collect();
        if revalued_items.is_empty() {
            return Ok(());
        }
        let rev_dates = self.reversed_entry_dates(store, company)?;

        let fx_events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;
        for ev in fx_events {
            let other: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            let other_no_active_window = rev_dates
                .get(&other.journal_entry_id)
                .is_some_and(|&r| r <= other.period_end);
            if other.journal_entry_id == p.journal_entry_id
                || other.period_end < p.period_end
                || other_no_active_window
            {
                continue;
            }
            if let Some(conflict) = other.items.iter().find(|i| {
                !i.balance_delta.is_zero()
                    && revalued_items.contains(&(i.subledger, i.invoice_id.clone()))
            }) {
                return Err(ErpError::Validation(format!(
                    "cannot post non-reversing FX revaluation '{}' on {}: invoice '{}' already has an active FX revaluation '{}' on {}; reverse later revaluations on or before their period end first",
                    p.journal_entry_id, p.period_end, conflict.invoice_id, other.journal_entry_id, other.period_end
                )));
            }
        }

        for (kind, agg, settle_ev, cn_ev) in [
            (SubledgerKind::Ap, "ap", "ap.payment_posted", "ap.credit_note_applied"),
            (SubledgerKind::Ar, "ar", "ar.receipt_posted", "ar.credit_note_applied"),
        ] {
            let events = store.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                ..Default::default()
            })?;
            for ev in events {
                if ev.event_type == settle_ev {
                    let s: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                    let has_active_window = rev_dates
                        .get(&s.journal_entry_id)
                        .is_none_or(|&r| r > s.settlement_date);
                    if revalued_items.contains(&(kind, s.invoice_id.clone()))
                        && has_active_window
                        && s.settlement_date > p.period_end
                    {
                        return Err(ErpError::Validation(format!(
                            "cannot post non-reversing FX revaluation '{}' on {}: invoice '{}' already has settlement '{}' active on {}; use auto_reverse_next_period=true or reverse settlements on or before their settlement date first",
                            p.journal_entry_id, p.period_end, s.invoice_id, s.settlement_id, s.settlement_date
                        )));
                    }
                } else if ev.event_type == cn_ev {
                    let app: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                    let app_has_active_window = !app
                        .journal_entry_id
                        .as_ref()
                        .and_then(|je| rev_dates.get(je))
                        .is_some_and(|&r| r <= app.apply_date);
                    if app_has_active_window && app.apply_date > p.period_end {
                        if revalued_items.contains(&(kind, app.target_invoice_id.clone())) {
                            return Err(ErpError::Validation(format!(
                                "cannot post non-reversing FX revaluation '{}' on {}: invoice '{}' already has credit-note application '{}' active on {}; use auto_reverse_next_period=true or reverse applications on or before their apply date first",
                                p.journal_entry_id, p.period_end, app.target_invoice_id, app.application_id, app.apply_date
                            )));
                        }
                        if revalued_items.contains(&(kind, app.credit_note_id.clone())) {
                            return Err(ErpError::Validation(format!(
                                "cannot post non-reversing FX revaluation '{}' on {}: credit note '{}' already has credit-note application '{}' active on {}; use auto_reverse_next_period=true or reverse applications on or before their apply date first",
                                p.journal_entry_id, p.period_end, app.credit_note_id, app.application_id, app.apply_date
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Rejects reversing an `fx.revalued` journal entry when any revalued item has a subsequent
    /// unreversed settlement, unreversed credit-note application, or later unreversed `fx.revalued`
    /// event on or after `p.period_end` (preventing double-clearing of GL `1200`/`2100` & `6110`).
    pub(crate) fn ensure_fx_revaluation_reversible(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        journal_entry_id: &str,
        reversal_date: NaiveDate,
    ) -> ErpResult<()> {
        let fx_events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;
        let mut target: Option<FxRevaluedEventPayload> = None;
        for ev in fx_events {
            let p: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            if p.journal_entry_id == journal_entry_id {
                target = Some(p);
                break;
            }
        }
        let Some(p) = target else {
            return Ok(());
        };
        self.validate_fx_revaluation_reversibility_payload(store, company, &p, reversal_date, true)
    }

    fn validate_fx_revaluation_reversibility_payload(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        p: &FxRevaluedEventPayload,
        reversal_date: NaiveDate,
        already_persisted: bool,
    ) -> ErpResult<()> {
        let journal_entry_id = &p.journal_entry_id;
        let revalued_items: BTreeSet<(SubledgerKind, String)> = p
            .items
            .iter()
            .filter(|i| !i.balance_delta.is_zero())
            .map(|i| (i.subledger, i.invoice_id.clone()))
            .collect();
        if revalued_items.is_empty() {
            return Ok(());
        }

        let reversed_all = self.reversed_entry_ids_as_of(store, company, NaiveDate::MAX)?;
        let reversed_as_of = self.reversed_entry_ids_as_of(store, company, reversal_date)?;
        let is_reversed_by_reversal_date =
            |je: &str| reversed_all.contains(je) && reversed_as_of.contains(je);
        let fx_events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("fx.revalued".to_string()),
            ..Default::default()
        })?;

        // 1. Reject if any later fx.revalued event covering any revalued item on/after p.period_end
        //    is not reversed on or before `reversal_date` (except an immediate pre-commit
        //    auto-reversal whose reversal_date < other.period_end, which cancels completely before
        //    `other` was computed).
        for ev in fx_events {
            let other: FxRevaluedEventPayload = serde_json::from_value(ev.payload)?;
            if other.journal_entry_id == p.journal_entry_id
                || other.period_end < p.period_end
                || is_reversed_by_reversal_date(&other.journal_entry_id)
            {
                continue;
            }
            if !already_persisted && reversal_date < other.period_end {
                continue;
            }
            if let Some(conflict) = other.items.iter().find(|i| {
                !i.balance_delta.is_zero()
                    && revalued_items.contains(&(i.subledger, i.invoice_id.clone()))
            }) {
                return Err(ErpError::Validation(format!(
                    "cannot reverse FX revaluation journal '{journal_entry_id}' on {reversal_date}: invoice '{}' has a subsequent FX revaluation '{}' on {} not reversed on or before {reversal_date}; reverse later revaluations on or before {reversal_date} first",
                    conflict.invoice_id, other.journal_entry_id, other.period_end
                )));
            }
        }

        // 2. Reject if any revalued item has a subsequent settlement or CN application not
        //    reversed on or before `reversal_date`, except for an immediate pre-commit
        //    auto-reversal (`!already_persisted`) whose `reversal_date <= settlement/apply date`
        //    and `revaluation_delta_cleared == 0` (which cancels completely before the settlement).
        for (kind, agg, settle_ev, cn_ev) in [
            (SubledgerKind::Ap, "ap", "ap.payment_posted", "ap.credit_note_applied"),
            (SubledgerKind::Ar, "ar", "ar.receipt_posted", "ar.credit_note_applied"),
        ] {
            let events = store.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                ..Default::default()
            })?;
            for ev in events {
                if ev.event_type == settle_ev {
                    let s: SubledgerSettlementPayload = serde_json::from_value(ev.payload)?;
                    if revalued_items.contains(&(kind, s.invoice_id.clone()))
                        && !is_reversed_by_reversal_date(&s.journal_entry_id)
                    {
                        let cancelled_before_settlement = !already_persisted
                            && s.revaluation_delta_cleared.is_zero()
                            && reversal_date <= s.settlement_date;
                        if !cancelled_before_settlement
                            && (s.settlement_date > p.period_end
                                || !s.revaluation_delta_cleared.is_zero())
                        {
                            return Err(ErpError::Validation(format!(
                                "cannot reverse FX revaluation journal '{journal_entry_id}' on {reversal_date}: invoice '{}' has subsequent settlement '{}' on {} not reversed on or before {reversal_date}; reverse settlements on or before {reversal_date} first",
                                s.invoice_id, s.settlement_id, s.settlement_date
                            )));
                        }
                    }
                } else if ev.event_type == cn_ev {
                    let app: CreditNoteAppliedPayload = serde_json::from_value(ev.payload)?;
                    let app_reversed_by_reversal_date = app
                        .journal_entry_id
                        .as_ref()
                        .is_some_and(|je| is_reversed_by_reversal_date(je));
                    if !app_reversed_by_reversal_date {
                        if revalued_items.contains(&(kind, app.target_invoice_id.clone())) {
                            let cancelled_before_apply = !already_persisted
                                && app.revaluation_delta_cleared.is_zero()
                                && reversal_date <= app.apply_date;
                            if !cancelled_before_apply
                                && (app.apply_date > p.period_end
                                    || !app.revaluation_delta_cleared.is_zero())
                            {
                                return Err(ErpError::Validation(format!(
                                    "cannot reverse FX revaluation journal '{journal_entry_id}' on {reversal_date}: invoice '{}' has subsequent credit-note application '{}' on {} not reversed on or before {reversal_date}",
                                    app.target_invoice_id, app.application_id, app.apply_date
                                )));
                            }
                        }
                        if revalued_items.contains(&(kind, app.credit_note_id.clone())) {
                            let cancelled_before_apply = !already_persisted
                                && app.credit_note_revaluation_delta_cleared.is_zero()
                                && reversal_date <= app.apply_date;
                            if !cancelled_before_apply
                                && (app.apply_date > p.period_end
                                    || !app.credit_note_revaluation_delta_cleared.is_zero())
                            {
                                return Err(ErpError::Validation(format!(
                                    "cannot reverse FX revaluation journal '{journal_entry_id}' on {reversal_date}: credit note '{}' has subsequent credit-note application '{}' on {} not reversed on or before {reversal_date}",
                                    app.credit_note_id, app.application_id, app.apply_date
                                )));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

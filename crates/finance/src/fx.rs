use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventStore, FiscalPeriod, FxTable, JournalEntry, JournalLine,
    Permission,
};

use crate::gl::{date_to_utc, FinanceEngine, PostedJournal};
use crate::subledger::SubledgerKind;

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

/// Computes the time-weighted daily average FX rate (`1 from_ccy = rate * to_ccy`) over `[from, to]`.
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

    let mut sum = Decimal::ZERO;
    let mut count: u64 = 0;
    let mut cur = from;
    while cur <= to {
        if let Ok(r) = fx_table.rate(from_ccy, to_ccy, cur) {
            sum += r;
            count += 1;
        }
        cur += Duration::days(1);
    }
    if count == 0 {
        return fx_table.rate(from_ccy, to_ccy, to);
    }
    Ok((sum / Decimal::from(count)).round_dp_with_strategy(8, RoundingStrategy::MidpointNearestEven))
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
        self.validate_period_writable(store, actor, company, FiscalPeriod::from_date(period_end))?;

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
            if item.currency == item.functional_currency || item.open_amount <= Decimal::ZERO {
                continue;
            }
            let closing_rate =
                fx_table.rate(item.currency, item.functional_currency, period_end)?;
            let prior_delta = prior_deltas
                .get(&(item.subledger, item.invoice_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let carrying_fn = item.open_functional_amount + prior_delta;
            let revalued_fn = (item.open_amount * closing_rate).round_dp_with_strategy(
                item.functional_currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            );
            let balance_delta = revalued_fn - carrying_fn;
            if balance_delta.is_zero() {
                continue;
            }

            let unrealized_gain_loss = match item.subledger {
                SubledgerKind::Ar => balance_delta,  // Asset up => Gain
                SubledgerKind::Ap => -balance_delta, // Liability up => Loss
            };
            net_unrealized_gain_loss += unrealized_gain_loss;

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
            self.validate_period_writable(store, actor, company, FiscalPeriod::from_date(rev_date))?;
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
        let fx_ev = EventEnvelope::new(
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

        let reval_posted = self.post_journal_checked(store, actor, entry, vec![fx_ev])?;

        let reversal_journal = if let Some(rev_date) = reversal_date {
            Some(self.reverse_journal(store, actor, &reval_posted.entry.id, rev_date)?)
        } else {
            None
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

    fn active_revaluation_deltas(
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
                    *deltas
                        .entry((item.subledger, item.invoice_id))
                        .or_insert(Decimal::ZERO) += item.balance_delta;
                }
            }
        }
        Ok(deltas)
    }
}

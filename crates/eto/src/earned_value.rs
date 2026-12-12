//! Milestone Billing (canonical `TaxInvoice` + balanced Universal Journal AR/Revenue/Deferred
//! postings) and ANSI/EIA-748 Earned Value Management (`EV`, `CPI`, `SPI`, `EAC`, `margin_pct`).

use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, Currency, ErpError, ErpResult, EventEnvelope, EventStore,
    FiscalPeriod, InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, Permission,
    TaxInvoice, TaxInvoiceLine, Unit, WbsId, accounts,
};
use bomcad_finance::{FinanceEngine, PostedJournal, SubledgerInvoicePosting};

use crate::project::EtoProject;

/// How revenue is recognized when a project billing milestone is invoiced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevenueRecognitionMode {
    /// Direct recognition on milestone completion: `DR AR (1200) / CR ETO_PROJECT_REVENUE (4100)`.
    DirectRevenue,
    /// Advance / progress deposit billed before performance obligation is met:
    /// `DR AR (1200) / CR DEFERRED_REVENUE (2400)`.
    DeferredBilling,
    /// Billed to AR (`1200`) as ETO revenue (`4100`) AND releases prior `DEFERRED_REVENUE` (`2400`)
    /// into `ETO_PROJECT_REVENUE` (`4100`).
    BillAndReleaseDeferred,
}

/// Lifecycle status of a [`BillingMilestone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStatus {
    Pending,
    ReadyToBill,
    Billed,
}

/// Commercial billing milestone bound to a specific [`WbsId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingMilestone {
    pub milestone_id: String,
    pub wbs_id: WbsId,
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub billing_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub target_date: NaiveDate,
    pub recognition_mode: RevenueRecognitionMode,
    pub status: MilestoneStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billed_date: Option<NaiveDate>,
}

impl BillingMilestone {
    pub fn new(
        milestone_id: impl Into<String>,
        wbs_id: impl Into<WbsId>,
        name: impl Into<String>,
        billing_pct: Decimal,
        amount: Decimal,
        target_date: NaiveDate,
        recognition_mode: RevenueRecognitionMode,
    ) -> Self {
        Self {
            milestone_id: milestone_id.into(),
            wbs_id: wbs_id.into(),
            name: name.into(),
            billing_pct,
            amount,
            target_date,
            recognition_mode,
            status: MilestoneStatus::Pending,
            invoice_id: None,
            journal_entry_id: None,
            billed_date: None,
        }
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.milestone_id.trim().is_empty() {
            return Err(ErpError::Validation("milestone_id cannot be empty".into()));
        }
        if self.amount <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "milestone '{}' amount must be positive",
                self.milestone_id
            )));
        }
        if self.billing_pct <= Decimal::ZERO || self.billing_pct > Decimal::from(100) {
            return Err(ErpError::Validation(format!(
                "milestone '{}' billing_pct must be in (0, 100]",
                self.milestone_id
            )));
        }
        Ok(())
    }
}

/// Command parameters for billing an ETO project milestone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneBillingInput {
    pub milestone_id: String,
    pub invoice_id: String,
    pub series: String,
    pub folio: String,
    pub billing_date: NaiveDate,
    pub due_date: NaiveDate,
    pub seller: PartyTaxInfo,
    pub buyer: PartyTaxInfo,
    pub payment_terms: String,
    pub payment_method: String,
    pub payment_form: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    pub tax_category: String,
    /// Decimal fraction (e.g. `0.00`, `0.19`, `0.16`).
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_rate: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_rate_to_functional: Option<Decimal>,
    /// Amount of prior `DEFERRED_REVENUE` (`2400`) to release into `ETO_PROJECT_REVENUE` (`4100`)
    /// when `recognition_mode == RevenueRecognitionMode::BillAndReleaseDeferred`.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub deferred_release_amount: Option<Decimal>,
}

/// Result of billing a project milestone: canonical `TaxInvoice`, AR + GL postings, and `wbs.*` event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MilestoneBillingOutcome {
    pub milestone_id: String,
    pub wbs_id: WbsId,
    pub invoice: TaxInvoice,
    pub ar_posting: SubledgerInvoicePosting,
    pub journal_entry: JournalEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_release_posting: Option<PostedJournal>,
    pub wbs_event: EventEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MilestoneBilledPayload {
    pub project_id: String,
    pub milestone_id: String,
    pub wbs_id: WbsId,
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub billed_date: NaiveDate,
    pub recognition_mode: RevenueRecognitionMode,
    #[serde(with = "rust_decimal::serde::str")]
    pub billed_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub recognized_revenue_delta: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub deferred_revenue_delta: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub deferred_revenue_functional_delta: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DeferredReleasedPayload {
    pub project_id: String,
    pub wbs_id: WbsId,
    pub journal_entry_id: String,
    pub release_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub functional_amount: Decimal,
}

/// Earned Value breakdown for a single WBS element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WbsEarnedValue {
    pub wbs_id: WbsId,
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_budget: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub earned_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub committed_po_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub percent_complete: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub cpi: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub spi: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub eac: Decimal,
}

/// Project-level ANSI/EIA-748 Earned Value Management (EVM) and margin forecast snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarnedValueMetrics {
    pub project_id: String,
    pub root_wbs: WbsId,
    pub as_of: NaiveDate,
    pub currency: Currency,
    /// Budget at Completion (BAC).
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_budget: Decimal,
    /// Planned Value (PV / BCWS) as of `as_of`.
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_value: Decimal,
    /// Earned Value (EV / BCWP) = `sum(planned_budget_i * pct_complete_i / 100)`.
    #[serde(with = "rust_decimal::serde::str")]
    pub earned_value: Decimal,
    /// Open un-received WBS-tagged Purchase Order commitments.
    #[serde(with = "rust_decimal::serde::str")]
    pub committed_po_cost: Decimal,
    /// Actual Cost (AC / ACWP) incurred to date (Q-stock receipts, WIP, direct project charges).
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cost: Decimal,
    /// Weighted physical percent complete (`EV / BAC * 100`).
    #[serde(with = "rust_decimal::serde::str")]
    pub percent_complete: Decimal,
    /// Cost Variance (`EV - AC`; positive = under budget).
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_variance: Decimal,
    /// Schedule Variance (`EV - PV`; positive = ahead of schedule).
    #[serde(with = "rust_decimal::serde::str")]
    pub schedule_variance: Decimal,
    /// Cost Performance Index (`EV / AC`; `> 1.0` = favorable).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub cpi: Option<Decimal>,
    /// Schedule Performance Index (`EV / PV`; `> 1.0` = ahead of plan).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub spi: Option<Decimal>,
    /// Forecast / Estimate at Completion (`BAC / CPI` when `CPI > 0`, else `AC + (BAC - EV)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub eac: Decimal,
    /// Estimate to Complete (`max(EAC - AC, 0)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub etc: Decimal,
    /// Variance at Completion (`BAC - EAC`).
    #[serde(with = "rust_decimal::serde::str")]
    pub vac: Decimal,
    /// Total customer contract value.
    #[serde(with = "rust_decimal::serde::str")]
    pub contract_value: Decimal,
    /// Recognized project revenue (`4100`) billed/released to date.
    #[serde(with = "rust_decimal::serde::str")]
    pub billed_revenue: Decimal,
    /// Unrecognized milestone advance billing currently held in `DEFERRED_REVENUE` (`2400`).
    #[serde(with = "rust_decimal::serde::str")]
    pub deferred_revenue: Decimal,
    /// Forecast gross margin at completion (`contract_value - eac`).
    #[serde(with = "rust_decimal::serde::str")]
    pub forecast_margin: Decimal,
    /// Forecast gross margin percentage at completion (`(contract_value - eac) / contract_value * 100`).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub margin_pct: Option<Decimal>,
    /// Realized margin to date (`billed_revenue - actual_cost`).
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_margin: Decimal,
    /// Realized margin percentage (`(billed_revenue - actual_cost) / billed_revenue * 100`).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub realized_margin_pct: Option<Decimal>,
    pub wbs_breakdown: Vec<WbsEarnedValue>,
}

fn round_money(val: Decimal, currency: Currency) -> Decimal {
    val.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

fn round_index(val: Decimal) -> Decimal {
    val.round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
}

fn round_pct(val: Decimal) -> Decimal {
    val.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

/// Computes linear planned value (BCWS) for a single WBS element as of `as_of`.
fn planned_value_as_of(
    budget: Decimal,
    planned_start: NaiveDate,
    planned_finish: NaiveDate,
    as_of: NaiveDate,
    currency: Currency,
) -> Decimal {
    if budget <= Decimal::ZERO || as_of < planned_start {
        return Decimal::ZERO;
    }
    if as_of >= planned_finish || planned_finish <= planned_start {
        return round_money(budget, currency);
    }
    let total_days = (planned_finish - planned_start).num_days();
    let elapsed_days = (as_of - planned_start).num_days();
    round_money(
        budget * Decimal::from(elapsed_days) / Decimal::from(total_days),
        currency,
    )
}

/// Computes project-wide Earned Value (`EV`, `PV`, `AC`, `CPI`, `SPI`, `EAC`, `margin_pct`)
/// across all WBS elements in `project` as of `as_of`.
pub fn earned_value(project: &EtoProject, as_of: NaiveDate) -> EarnedValueMetrics {
    let hundred = Decimal::from(100);
    let mut planned_budget = Decimal::ZERO;
    let mut planned_value = Decimal::ZERO;
    let mut ev_total = Decimal::ZERO;
    let mut committed_po_cost = Decimal::ZERO;
    let mut actual_cost = Decimal::ZERO;
    let mut billed_revenue = Decimal::ZERO;
    let mut deferred_revenue = Decimal::ZERO;
    let mut wbs_breakdown = Vec::with_capacity(project.elements.len());

    for el in project.elements.values() {
        let pv = planned_value_as_of(
            el.planned_budget,
            el.planned_start,
            el.planned_finish,
            as_of,
            project.currency,
        );
        let ev = round_money(el.planned_budget * el.percent_complete / hundred, project.currency);

        let wbs_cpi = if el.actual_cost > Decimal::ZERO {
            Some(round_index(ev / el.actual_cost))
        } else {
            None
        };
        let wbs_spi = if pv > Decimal::ZERO {
            Some(round_index(ev / pv))
        } else {
            None
        };
        let wbs_eac = compute_eac(el.planned_budget, ev, el.actual_cost, project.currency);

        planned_budget += el.planned_budget;
        planned_value += pv;
        ev_total += ev;
        committed_po_cost += el.committed_po_cost;
        actual_cost += el.actual_cost;
        billed_revenue += el.billed_revenue;
        deferred_revenue += el.deferred_revenue_balance;

        wbs_breakdown.push(WbsEarnedValue {
            wbs_id: el.id.clone(),
            name: el.name.clone(),
            planned_budget: round_money(el.planned_budget, project.currency),
            planned_value: pv,
            earned_value: ev,
            committed_po_cost: round_money(el.committed_po_cost, project.currency),
            actual_cost: round_money(el.actual_cost, project.currency),
            percent_complete: round_pct(el.percent_complete),
            cpi: wbs_cpi,
            spi: wbs_spi,
            eac: wbs_eac,
        });
    }

    planned_budget = round_money(planned_budget, project.currency);
    planned_value = round_money(planned_value, project.currency);
    ev_total = round_money(ev_total, project.currency);
    committed_po_cost = round_money(committed_po_cost, project.currency);
    actual_cost = round_money(actual_cost, project.currency);
    billed_revenue = round_money(billed_revenue, project.currency);
    deferred_revenue = round_money(deferred_revenue, project.currency);

    let percent_complete = if planned_budget > Decimal::ZERO {
        round_pct(ev_total * hundred / planned_budget)
    } else {
        Decimal::ZERO
    };
    let cost_variance = round_money(ev_total - actual_cost, project.currency);
    let schedule_variance = round_money(ev_total - planned_value, project.currency);
    let cpi = if actual_cost > Decimal::ZERO {
        Some(round_index(ev_total / actual_cost))
    } else {
        None
    };
    let spi = if planned_value > Decimal::ZERO {
        Some(round_index(ev_total / planned_value))
    } else {
        None
    };
    let eac = compute_eac(planned_budget, ev_total, actual_cost, project.currency);
    let etc = round_money((eac - actual_cost).max(Decimal::ZERO), project.currency);
    let vac = round_money(planned_budget - eac, project.currency);

    let forecast_margin = round_money(project.contract_value - eac, project.currency);
    let margin_pct = if project.contract_value > Decimal::ZERO {
        Some(round_pct(forecast_margin * hundred / project.contract_value))
    } else {
        None
    };
    let realized_margin = round_money(billed_revenue - actual_cost, project.currency);
    let realized_margin_pct = if billed_revenue > Decimal::ZERO {
        Some(round_pct(realized_margin * hundred / billed_revenue))
    } else {
        None
    };

    EarnedValueMetrics {
        project_id: project.id.clone(),
        root_wbs: project.root_wbs.clone(),
        as_of,
        currency: project.currency,
        planned_budget,
        planned_value,
        earned_value: ev_total,
        committed_po_cost,
        actual_cost,
        percent_complete,
        cost_variance,
        schedule_variance,
        cpi,
        spi,
        eac,
        etc,
        vac,
        contract_value: round_money(project.contract_value, project.currency),
        billed_revenue,
        deferred_revenue,
        forecast_margin,
        margin_pct,
        realized_margin,
        realized_margin_pct,
        wbs_breakdown,
    }
}

fn compute_eac(bac: Decimal, ev: Decimal, ac: Decimal, currency: Currency) -> Decimal {
    if ac > Decimal::ZERO && ev > Decimal::ZERO {
        // Exact unrounded ratio BAC / (EV / AC) = BAC * AC / EV to eliminate intermediate rounding drift.
        round_money(bac * ac / ev, currency)
    } else {
        round_money(ac + (bac - ev).max(Decimal::ZERO), currency)
    }
}

/// Bills a project milestone:
/// 1. Builds a canonical [`TaxInvoice`] tagged with `wbs_id`.
/// 2. Posts a balanced Universal Journal & AR subledger entry via [`FinanceEngine::post_ar_invoice`]:
///    - `DirectRevenue`: `DR AR (1200) / CR ETO_PROJECT_REVENUE (4100)` (+ `CR TAX_PAYABLE (2200)` if taxed)
///    - `DeferredBilling`: `DR AR (1200) / CR DEFERRED_REVENUE (2400)` (+ tax if taxed)
///    - `BillAndReleaseDeferred`: posts AR/Revenue AND releases prior `DEFERRED_REVENUE` (`2400`)
///      via balanced `DR DEFERRED_REVENUE (2400) / CR ETO_PROJECT_REVENUE (4100)`.
/// 3. Persists `wbs.milestone_billed` to `EventStore`.
pub fn bill_milestone(
    project: &mut EtoProject,
    input: MilestoneBillingInput,
    finance: &FinanceEngine,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<MilestoneBillingOutcome> {
    Authorizer::check(actor, Permission::PostInvoice, &project.company, None)?;
    if input.tax_rate < Decimal::ZERO {
        return Err(ErpError::Validation("tax_rate cannot be negative".into()));
    }
    if input.due_date < input.billing_date {
        return Err(ErpError::Validation(
            "due_date cannot precede billing_date".into(),
        ));
    }

    let ms_idx = project
        .milestones
        .iter()
        .position(|m| m.milestone_id == input.milestone_id)
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "milestone '{}' not found on project '{}'",
                input.milestone_id, project.id
            ))
        })?;

    let ms = project.milestones[ms_idx].clone();
    if ms.status == MilestoneStatus::Billed {
        return Err(ErpError::Validation(format!(
            "milestone '{}' on project '{}' has already been billed (invoice {:?})",
            ms.milestone_id, project.id, ms.invoice_id
        )));
    }
    if !project.elements.contains_key(&ms.wbs_id) {
        return Err(ErpError::NotFound(format!(
            "milestone '{}' references unknown WBS '{}'",
            ms.milestone_id, ms.wbs_id
        )));
    }

    let fx_rate = input
        .fx_rate_to_functional
        .unwrap_or(project.fx_rate_to_functional);
    if fx_rate <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "fx_rate_to_functional must be positive".into(),
        ));
    }

    let deferred_release_amt = match ms.recognition_mode {
        RevenueRecognitionMode::BillAndReleaseDeferred => {
            let raw_amt = input.deferred_release_amount.unwrap_or(Decimal::ZERO);
            if raw_amt < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "deferred_release_amount cannot be negative".into(),
                ));
            }
            let amt = round_money(raw_amt, project.currency);
            if amt > Decimal::ZERO {
                Authorizer::check(actor, Permission::PostJournal, &project.company, None)?;
                let avail_deferred: Decimal = project
                    .elements
                    .values()
                    .map(|e| e.deferred_revenue_balance)
                    .sum();
                if amt > avail_deferred {
                    return Err(ErpError::Validation(format!(
                        "deferred_release_amount ({amt}) exceeds project deferred revenue balance ({avail_deferred})"
                    )));
                }
            }
            amt
        }
        _ => Decimal::ZERO,
    };

    let subtotal = round_money(ms.amount, project.currency);
    let tax_amount = round_money(subtotal * input.tax_rate, project.currency);
    let grand_total = subtotal + tax_amount;

    let issue_dt = input
        .billing_date
        .and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("valid noon time"))
        .and_utc();

    let invoice = TaxInvoice {
        invoice_id: input.invoice_id.clone(),
        company: project.company.clone(),
        series: input.series,
        folio: input.folio,
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: input.due_date,
        currency: project.currency,
        fx_rate_to_functional: fx_rate,
        seller: input.seller,
        buyer: input.buyer,
        payment_terms: input.payment_terms,
        payment_method: input.payment_method,
        payment_form: input.payment_form,
        buyer_reference: input.buyer_reference,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from(format!("MS-{}", ms.milestone_id)),
            description: format!("{} — {} ({}%)", project.name, ms.name, ms.billing_pct),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: subtotal,
            line_total: subtotal,
            commodity_code: input.commodity_code,
            tax_category: input.tax_category,
            tax_rate: input.tax_rate,
            tax_amount,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal,
        tax_total: tax_amount,
        withholding_total: Decimal::ZERO,
        grand_total,
        reference_po: None,
        reference_so: Some(project.id.clone()),
        wbs_id: Some(ms.wbs_id.clone()),
        partner_company: None,
    };

    let credit_account = match ms.recognition_mode {
        RevenueRecognitionMode::DeferredBilling => AccountCode::from(accounts::DEFERRED_REVENUE),
        RevenueRecognitionMode::DirectRevenue | RevenueRecognitionMode::BillAndReleaseDeferred => {
            AccountCode::from(accounts::ETO_PROJECT_REVENUE)
        }
    };

    // Stage and validate ALL three payloads (AR invoice + journal, optional deferred-release
    // journal, and wbs.milestone_billed) in memory BEFORE persisting anything, then commit them
    // in a single atomic `store.append(&batch)` call.
    let (ar_posting, mut batch) = finance.prepare_ar_invoice(
        store,
        actor,
        &invoice,
        project.functional_currency,
        Some(credit_account),
    )?;

    // Exact functional-currency deferred revenue booked on this milestone (for DeferredBilling).
    let booked_deferred_fn: Decimal = if ms.recognition_mode == RevenueRecognitionMode::DeferredBilling
    {
        ar_posting
            .journal
            .entry
            .lines
            .iter()
            .filter(|l| l.account.as_str() == accounts::DEFERRED_REVENUE)
            .map(|l| l.functional_credit - l.functional_debit)
            .sum()
    } else {
        Decimal::ZERO
    };

    // Compute exact historical functional-currency deferred release across project WBS elements
    // (IAS 21 / ASC 830: deferred revenue is non-monetary and releases at historical FX rate).
    let (deferred_release_fn, drain_plan): (Decimal, Vec<(WbsId, Decimal, Decimal)>) =
        if deferred_release_amt > Decimal::ZERO {
            let mut to_drain = deferred_release_amt;
            let mut total_fn = Decimal::ZERO;
            let mut plan = Vec::new();
            let mut order: Vec<WbsId> = Vec::with_capacity(project.elements.len());
            if project.elements.contains_key(&ms.wbs_id) {
                order.push(ms.wbs_id.clone());
            }
            for id in project.elements.keys() {
                if id != &ms.wbs_id {
                    order.push(id.clone());
                }
            }
            for id in order {
                if to_drain <= Decimal::ZERO {
                    break;
                }
                let el = &project.elements[&id];
                if el.deferred_revenue_balance <= Decimal::ZERO {
                    continue;
                }
                let take = el.deferred_revenue_balance.min(to_drain);
                let take_fn = if el.deferred_revenue_functional_balance > Decimal::ZERO {
                    if take == el.deferred_revenue_balance {
                        el.deferred_revenue_functional_balance
                    } else {
                        round_money(
                            el.deferred_revenue_functional_balance * take
                                / el.deferred_revenue_balance,
                            project.functional_currency,
                        )
                        .min(el.deferred_revenue_functional_balance)
                    }
                } else {
                    round_money(
                        take * project.fx_rate_to_functional,
                        project.functional_currency,
                    )
                };
                total_fn += take_fn;
                plan.push((id, take, take_fn));
                to_drain -= take;
            }
            (total_fn, plan)
        } else {
            (Decimal::ZERO, Vec::new())
        };

    let deferred_release_posting = if deferred_release_amt > Decimal::ZERO {
        let rel_je_id = format!("ETO-DEF-REL-{}", input.invoice_id);
        let mut dr = JournalLine::debit(
            accounts::DEFERRED_REVENUE,
            deferred_release_amt,
            project.currency,
            format!(
                "Deferred revenue release for project {} milestone {}",
                project.id, ms.milestone_id
            ),
        )
        .with_wbs(Some(ms.wbs_id.clone()));
        dr.functional_currency = project.functional_currency;
        dr.functional_debit = deferred_release_fn;
        dr.functional_credit = Decimal::ZERO;

        let mut cr = JournalLine::credit(
            accounts::ETO_PROJECT_REVENUE,
            deferred_release_amt,
            project.currency,
            format!(
                "ETO project revenue recognized for {} milestone {}",
                project.id, ms.milestone_id
            ),
        )
        .with_wbs(Some(ms.wbs_id.clone()));
        cr.functional_currency = project.functional_currency;
        cr.functional_debit = Decimal::ZERO;
        cr.functional_credit = deferred_release_fn;

        let rel_je = JournalEntry {
            id: rel_je_id,
            company: project.company.clone(),
            posting_date: input.billing_date,
            document_date: input.billing_date,
            period: FiscalPeriod::from_date(input.billing_date),
            reference: input.invoice_id.clone(),
            source_event_id: Some(ar_posting.journal.event_id),
            reverses_entry_id: None,
            lines: vec![dr, cr],
            posted_by: actor.id.clone(),
        };
        rel_je.validate_balanced()?;
        let (rel_posted, rel_ev) = finance.prepare_journal(store, actor, rel_je)?;
        if rel_posted.entry.id == ar_posting.journal.entry.id {
            return Err(ErpError::Validation(format!(
                "duplicate journal entry id '{}' in milestone billing batch",
                rel_posted.entry.id
            )));
        }
        batch.push(rel_ev);
        Some(rel_posted)
    } else {
        None
    };

    let (recognized_revenue_delta, deferred_revenue_delta, deferred_revenue_functional_delta) =
        match ms.recognition_mode {
            RevenueRecognitionMode::DirectRevenue => (subtotal, Decimal::ZERO, Decimal::ZERO),
            RevenueRecognitionMode::DeferredBilling => (Decimal::ZERO, subtotal, booked_deferred_fn),
            RevenueRecognitionMode::BillAndReleaseDeferred => (
                subtotal + deferred_release_amt,
                -deferred_release_amt,
                -deferred_release_fn,
            ),
        };

    let wbs_payload = MilestoneBilledPayload {
        project_id: project.id.clone(),
        milestone_id: ms.milestone_id.clone(),
        wbs_id: ms.wbs_id.clone(),
        invoice_id: invoice.invoice_id.clone(),
        journal_entry_id: ar_posting.journal.entry.id.clone(),
        billed_date: input.billing_date,
        recognition_mode: ms.recognition_mode,
        billed_amount: subtotal,
        recognized_revenue_delta,
        deferred_revenue_delta,
        deferred_revenue_functional_delta,
    };

    let mut wbs_env = EventEnvelope::new(
        project.company.clone(),
        Some(project.plant.clone()),
        &actor.id,
        writer_id,
        "wbs",
        project.root_wbs.as_str(),
        "wbs.milestone_billed",
        serde_json::to_value(&wbs_payload)?,
    );
    wbs_env.causation_id = Some(ar_posting.journal.event_id);
    let wbs_env_id = wbs_env.id;
    batch.push(wbs_env);

    let appended = store.append(&batch)?;
    let wbs_event = appended
        .into_iter()
        .find(|ev| ev.id == wbs_env_id)
        .ok_or_else(|| ErpError::Storage("wbs.milestone_billed not appended".into()))?;

    // Apply in-memory updates after store persistence.
    let ms_mut = &mut project.milestones[ms_idx];
    ms_mut.status = MilestoneStatus::Billed;
    ms_mut.invoice_id = Some(invoice.invoice_id.clone());
    ms_mut.journal_entry_id = Some(ar_posting.journal.entry.id.clone());
    ms_mut.billed_date = Some(input.billing_date);

    if let Some(el) = project.elements.get_mut(&ms.wbs_id) {
        el.billed_revenue += recognized_revenue_delta;
        if deferred_revenue_delta > Decimal::ZERO {
            el.deferred_revenue_balance += deferred_revenue_delta;
            el.deferred_revenue_functional_balance += deferred_revenue_functional_delta;
        }
    }
    for (id, take, take_fn) in drain_plan {
        if let Some(el) = project.elements.get_mut(&id) {
            el.deferred_revenue_balance -= take;
            el.deferred_revenue_functional_balance =
                (el.deferred_revenue_functional_balance - take_fn).max(Decimal::ZERO);
        }
    }

    let journal_entry = ar_posting.journal.entry.clone();
    Ok(MilestoneBillingOutcome {
        milestone_id: ms.milestone_id,
        wbs_id: ms.wbs_id,
        invoice,
        ar_posting,
        journal_entry,
        deferred_release_posting,
        wbs_event,
    })
}

/// Standalone release of deferred milestone revenue (`DR DEFERRED_REVENUE 2400 / CR ETO_PROJECT_REVENUE 4100`)
/// when a performance obligation (e.g., FAT or commissioning) is completed without issuing a new AR invoice.
#[allow(clippy::too_many_arguments)]
pub fn release_deferred_revenue(
    project: &mut EtoProject,
    wbs_id: &WbsId,
    amount: Decimal,
    release_date: NaiveDate,
    reference: impl Into<String>,
    finance: &FinanceEngine,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<(PostedJournal, EventEnvelope)> {
    Authorizer::check(actor, Permission::PostJournal, &project.company, None)?;
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "deferred revenue release amount must be positive".into(),
        ));
    }
    let Some(el) = project.elements.get(wbs_id) else {
        return Err(ErpError::NotFound(format!(
            "WBS '{}' not found on project '{}'",
            wbs_id, project.id
        )));
    };
    let amount = round_money(amount, project.currency);
    if amount > el.deferred_revenue_balance {
        return Err(ErpError::Validation(format!(
            "release amount ({amount}) exceeds deferred revenue balance ({}) on WBS '{wbs_id}'",
            el.deferred_revenue_balance
        )));
    }

    let functional_amount = if el.deferred_revenue_functional_balance > Decimal::ZERO {
        if amount == el.deferred_revenue_balance {
            el.deferred_revenue_functional_balance
        } else {
            round_money(
                el.deferred_revenue_functional_balance * amount / el.deferred_revenue_balance,
                project.functional_currency,
            )
            .min(el.deferred_revenue_functional_balance)
        }
    } else {
        round_money(
            amount * project.fx_rate_to_functional,
            project.functional_currency,
        )
    };

    let reference = reference.into();
    let je_id = format!("ETO-DEF-REL-{}-{}", wbs_id, reference);
    let mut dr = JournalLine::debit(
        accounts::DEFERRED_REVENUE,
        amount,
        project.currency,
        format!("Deferred revenue release on WBS {wbs_id} ({reference})"),
    )
    .with_wbs(Some(wbs_id.clone()));
    dr.functional_currency = project.functional_currency;
    dr.functional_debit = functional_amount;
    dr.functional_credit = Decimal::ZERO;

    let mut cr = JournalLine::credit(
        accounts::ETO_PROJECT_REVENUE,
        amount,
        project.currency,
        format!("ETO revenue recognized on WBS {wbs_id} ({reference})"),
    )
    .with_wbs(Some(wbs_id.clone()));
    cr.functional_currency = project.functional_currency;
    cr.functional_debit = Decimal::ZERO;
    cr.functional_credit = functional_amount;

    let je = JournalEntry {
        id: je_id.clone(),
        company: project.company.clone(),
        posting_date: release_date,
        document_date: release_date,
        period: FiscalPeriod::from_date(release_date),
        reference,
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![dr, cr],
        posted_by: actor.id.clone(),
    };
    je.validate_balanced()?;

    let (posted, je_env) = finance.prepare_journal(store, actor, je)?;
    let payload = DeferredReleasedPayload {
        project_id: project.id.clone(),
        wbs_id: wbs_id.clone(),
        journal_entry_id: je_id,
        release_date,
        amount,
        functional_amount,
    };
    let mut env = EventEnvelope::new(
        project.company.clone(),
        Some(project.plant.clone()),
        &actor.id,
        writer_id,
        "wbs",
        project.root_wbs.as_str(),
        "wbs.deferred_revenue_released",
        serde_json::to_value(&payload)?,
    );
    env.causation_id = Some(posted.event_id);
    let wbs_env_id = env.id;
    let appended = store.append(&[je_env, env])?;
    let wbs_event = appended
        .into_iter()
        .find(|ev| ev.id == wbs_env_id)
        .ok_or_else(|| ErpError::Storage("wbs.deferred_revenue_released not appended".into()))?;

    if let Some(el) = project.elements.get_mut(wbs_id) {
        el.deferred_revenue_balance -= amount;
        el.deferred_revenue_functional_balance =
            (el.deferred_revenue_functional_balance - functional_amount).max(Decimal::ZERO);
        el.billed_revenue += amount;
    }

    Ok((posted, wbs_event))
}

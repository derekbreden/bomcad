use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, CostCenter, Currency, ErpError,
    ErpResult, EventEnvelope, EventStore, FiscalPeriod, JournalEntry, JournalLine, Permission,
    WbsId,
};

use crate::gl::{date_to_utc, FinanceEngine, PostedJournal};

/// Cost-center level payroll breakdown from an external payroll provider (Gusto, ADP, DATEV, CONTPAQi).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollCostCenterLine {
    pub cost_center: CostCenter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<WbsId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_pay: Decimal,
}

/// Payroll journal-import batch boundary validating balanced wages, employer taxes, withholdings,
/// and net cash clearing before posting into `5300` + liability/cash accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollBatch {
    pub batch_id: String,
    pub company: CompanyCode,
    pub pay_period_start: NaiveDate,
    pub pay_period_end: NaiveDate,
    pub posting_date: NaiveDate,
    pub currency: Currency,
    /// Account credited for net employee pay (defaults to `1100` Cash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_clearing_account: Option<AccountCode>,
    pub lines: Vec<PayrollCostCenterLine>,
}

/// Validated aggregate control totals for a [`PayrollBatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollTotals {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_wages: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employer_taxes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_payroll_expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_employee_withholdings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_pay: Decimal,
}

/// Result of importing a validated [`PayrollBatch`] into the Universal Journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollImportResult {
    pub batch_id: String,
    pub company: CompanyCode,
    pub currency: Currency,
    pub totals: PayrollTotals,
    pub journal: PostedJournal,
    pub payroll_event_id: bomcad_erp_core::EventId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PayrollImportedPayload {
    pub batch_id: String,
    pub journal_entry_id: String,
    pub pay_period_start: NaiveDate,
    pub pay_period_end: NaiveDate,
    pub posting_date: NaiveDate,
    pub currency: Currency,
    pub totals: PayrollTotals,
    pub cost_center_count: usize,
}

impl PayrollBatch {
    /// Validates every cost-center line (`gross_wages == employee_withholdings + net_pay`,
    /// non-negative amounts, valid pay period) and returns aggregate control totals.
    pub fn validate(&self) -> ErpResult<PayrollTotals> {
        if self.batch_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "payroll batch_id must not be empty".into(),
            ));
        }
        if self.pay_period_end < self.pay_period_start {
            return Err(ErpError::Validation(format!(
                "payroll batch '{}': pay_period_end ({}) precedes pay_period_start ({})",
                self.batch_id, self.pay_period_end, self.pay_period_start
            )));
        }
        if self.lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "payroll batch '{}' must contain at least one cost-center line",
                self.batch_id
            )));
        }

        let mut total_gross_wages = Decimal::ZERO;
        let mut total_employer_taxes = Decimal::ZERO;
        let mut total_employee_withholdings = Decimal::ZERO;
        let mut total_net_pay = Decimal::ZERO;

        for line in &self.lines {
            if line.gross_wages < Decimal::ZERO
                || line.employer_taxes < Decimal::ZERO
                || line.employee_withholdings < Decimal::ZERO
                || line.net_pay < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "payroll batch '{}' cost center '{}' contains negative amounts",
                    self.batch_id, line.cost_center
                )));
            }
            let line_sum = line
                .employee_withholdings
                .checked_add(line.net_pay)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "payroll batch '{}' cost center '{}' withholdings + net_pay numeric overflow",
                        self.batch_id, line.cost_center
                    ))
                })?;
            if line.gross_wages != line_sum {
                return Err(ErpError::Validation(format!(
                    "unbalanced payroll line for cost center '{}': gross_wages ({}) != withholdings ({}) + net_pay ({})",
                    line.cost_center,
                    line.gross_wages,
                    line.employee_withholdings,
                    line.net_pay
                )));
            }
            total_gross_wages = total_gross_wages.checked_add(line.gross_wages).ok_or_else(|| {
                ErpError::Validation(format!(
                    "payroll batch '{}' total gross_wages numeric overflow",
                    self.batch_id
                ))
            })?;
            total_employer_taxes =
                total_employer_taxes
                    .checked_add(line.employer_taxes)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "payroll batch '{}' total employer_taxes numeric overflow",
                            self.batch_id
                        ))
                    })?;
            total_employee_withholdings = total_employee_withholdings
                .checked_add(line.employee_withholdings)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "payroll batch '{}' total employee_withholdings numeric overflow",
                        self.batch_id
                    ))
                })?;
            total_net_pay = total_net_pay.checked_add(line.net_pay).ok_or_else(|| {
                ErpError::Validation(format!(
                    "payroll batch '{}' total net_pay numeric overflow",
                    self.batch_id
                ))
            })?;
        }

        let total_payroll_expense = total_gross_wages
            .checked_add(total_employer_taxes)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "payroll batch '{}' total payroll expense numeric overflow",
                    self.batch_id
                ))
            })?;
        if total_payroll_expense <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "payroll batch '{}' total payroll expense must be positive",
                self.batch_id
            )));
        }

        Ok(PayrollTotals {
            total_gross_wages,
            total_employer_taxes,
            total_payroll_expense,
            total_employee_withholdings,
            total_net_pay,
        })
    }
}

impl FinanceEngine {
    /// Imports a validated [`PayrollBatch`] across cost centers into `5300` (`PAYROLL_EXPENSE`),
    /// `2220` (`WITHHOLDING_TAX_PAYABLE`), `2230` (`EMPLOYER_PAYROLL_TAX_PAYABLE`), and net cash
    /// clearing (`1100` by default), emitting both `journal.posted` and `payroll.imported` atomically.
    pub fn import_payroll_batch(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        batch: &PayrollBatch,
    ) -> ErpResult<PayrollImportResult> {
        Authorizer::check(actor, Permission::PostJournal, &batch.company, None)?;
        let totals = batch.validate()?;

        let mut lines = Vec::new();
        for cc_line in &batch.lines {
            if cc_line.gross_wages > Decimal::ZERO {
                let mut l = JournalLine::debit(
                    accounts::PAYROLL_EXPENSE,
                    cc_line.gross_wages,
                    batch.currency,
                    format!(
                        "Payroll gross wages ({}..{}) - CC {}",
                        batch.pay_period_start, batch.pay_period_end, cc_line.cost_center
                    ),
                )
                .with_wbs(cc_line.wbs.clone());
                l.cost_center = Some(cc_line.cost_center.clone());
                lines.push(l);
            }
            if cc_line.employer_taxes > Decimal::ZERO {
                let mut l = JournalLine::debit(
                    accounts::PAYROLL_EXPENSE,
                    cc_line.employer_taxes,
                    batch.currency,
                    format!(
                        "Employer payroll taxes ({}..{}) - CC {}",
                        batch.pay_period_start, batch.pay_period_end, cc_line.cost_center
                    ),
                )
                .with_wbs(cc_line.wbs.clone());
                l.cost_center = Some(cc_line.cost_center.clone());
                lines.push(l);
            }
        }

        if totals.total_employee_withholdings > Decimal::ZERO {
            lines.push(JournalLine::credit(
                accounts::WITHHOLDING_TAX_PAYABLE,
                totals.total_employee_withholdings,
                batch.currency,
                format!("Employee payroll withholdings - batch {}", batch.batch_id),
            ));
        }
        if totals.total_employer_taxes > Decimal::ZERO {
            lines.push(JournalLine::credit(
                accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
                totals.total_employer_taxes,
                batch.currency,
                format!("Employer payroll tax payable - batch {}", batch.batch_id),
            ));
        }
        if totals.total_net_pay > Decimal::ZERO {
            let clearing_acct = batch
                .net_clearing_account
                .clone()
                .unwrap_or_else(|| AccountCode::from(accounts::CASH));
            lines.push(JournalLine::credit(
                clearing_acct,
                totals.total_net_pay,
                batch.currency,
                format!("Net payroll cash clearing - batch {}", batch.batch_id),
            ));
        }

        let je_id = format!("PAYROLL-{}", batch.batch_id);
        let entry = JournalEntry {
            id: je_id.clone(),
            company: batch.company.clone(),
            posting_date: batch.posting_date,
            document_date: batch.posting_date,
            period: FiscalPeriod::from_date(batch.posting_date),
            reference: format!("PAYROLL:{}", batch.batch_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };

        let payload = PayrollImportedPayload {
            batch_id: batch.batch_id.clone(),
            journal_entry_id: je_id,
            pay_period_start: batch.pay_period_start,
            pay_period_end: batch.pay_period_end,
            posting_date: batch.posting_date,
            currency: batch.currency,
            totals: totals.clone(),
            cost_center_count: batch.lines.len(),
        };
        let pr_ev = EventEnvelope::new(
            batch.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "journal",
            &batch.batch_id,
            "payroll.imported",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(date_to_utc(batch.posting_date));
        let payroll_event_id = pr_ev.id;

        let journal = self.post_journal_checked(store, actor, entry, vec![pr_ev])?;
        Ok(PayrollImportResult {
            batch_id: batch.batch_id.clone(),
            company: batch.company.clone(),
            currency: batch.currency,
            totals,
            journal,
            payroll_event_id,
        })
    }
}

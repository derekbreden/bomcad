//! Formally verified payroll and bounded sales-tax conservation laws.
//!
//! Enforces gross-to-net payroll balance, FICA/H-2A wage partitioning, batch-level
//! debit/credit conservation, and exempt/rate-bounded sales-tax totals in pure minor-unit
//! integer arithmetic with zero external dependencies.

#[cfg(verus_only)]
use vstd::prelude::*;

/// Validation failure returned by [`verify_payroll_line`] or [`verify_payroll_batch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum PayrollError {
    UnbalancedLine,
    H2aExceedsGross,
    EmptyBatch,
    NonPositiveExpense,
    Overflow,
}

/// Proof-carrying verified payroll cost-center line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct VerifiedPayrollLine {
    gross_wages: u128,
    employee_withholdings: u128,
    net_pay: u128,
    employer_taxes: u128,
    h2a_exempt_wages: u128,
    fica_subject_wages: u128,
    employer_total_cost: u128,
}

#[cfg(verus_only)]
verus! {
    impl VerifiedPayrollLine {
        pub closed spec fn spec_gross_wages(&self) -> u128 { self.gross_wages }
        pub closed spec fn spec_employee_withholdings(&self) -> u128 { self.employee_withholdings }
        pub closed spec fn spec_net_pay(&self) -> u128 { self.net_pay }
        pub closed spec fn spec_employer_taxes(&self) -> u128 { self.employer_taxes }
        pub closed spec fn spec_h2a_exempt_wages(&self) -> u128 { self.h2a_exempt_wages }
        pub closed spec fn spec_fica_subject_wages(&self) -> u128 { self.fica_subject_wages }
        pub closed spec fn spec_employer_total_cost(&self) -> u128 { self.employer_total_cost }

        pub open spec fn well_formed(&self) -> bool {
            (self.spec_employee_withholdings() as int) + (self.spec_net_pay() as int)
                == (self.spec_gross_wages() as int)
            && (self.spec_h2a_exempt_wages() as int) + (self.spec_fica_subject_wages() as int)
                == (self.spec_gross_wages() as int)
            && (self.spec_employer_total_cost() as int)
                == (self.spec_gross_wages() as int) + (self.spec_employer_taxes() as int)
        }
    }
}

impl VerifiedPayrollLine {
    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_gross_wages()))]
    pub const fn gross_wages(&self) -> u128 {
        self.gross_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_employee_withholdings()))]
    pub const fn employee_withholdings(&self) -> u128 {
        self.employee_withholdings
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_net_pay()))]
    pub const fn net_pay(&self) -> u128 {
        self.net_pay
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_employer_taxes()))]
    pub const fn employer_taxes(&self) -> u128 {
        self.employer_taxes
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_h2a_exempt_wages()))]
    pub const fn h2a_exempt_wages(&self) -> u128 {
        self.h2a_exempt_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_fica_subject_wages()))]
    pub const fn fica_subject_wages(&self) -> u128 {
        self.fica_subject_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_employer_total_cost()))]
    pub const fn employer_total_cost(&self) -> u128 {
        self.employer_total_cost
    }
}

/// Proof-carrying verified payroll register batch whose total employer expense equals
/// `net_pay + employee_withholdings + employer_taxes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct VerifiedPayrollBatch {
    line_count: usize,
    total_gross_wages: u128,
    total_employee_withholdings: u128,
    total_net_pay: u128,
    total_employer_taxes: u128,
    total_h2a_exempt_wages: u128,
    total_fica_subject_wages: u128,
    total_employer_cost: u128,
}

#[cfg(verus_only)]
verus! {
    impl VerifiedPayrollBatch {
        pub closed spec fn spec_line_count(&self) -> usize { self.line_count }
        pub closed spec fn spec_total_gross_wages(&self) -> u128 { self.total_gross_wages }
        pub closed spec fn spec_total_employee_withholdings(&self) -> u128 { self.total_employee_withholdings }
        pub closed spec fn spec_total_net_pay(&self) -> u128 { self.total_net_pay }
        pub closed spec fn spec_total_employer_taxes(&self) -> u128 { self.total_employer_taxes }
        pub closed spec fn spec_total_h2a_exempt_wages(&self) -> u128 { self.total_h2a_exempt_wages }
        pub closed spec fn spec_total_fica_subject_wages(&self) -> u128 { self.total_fica_subject_wages }
        pub closed spec fn spec_total_employer_cost(&self) -> u128 { self.total_employer_cost }
    }
}

impl VerifiedPayrollBatch {
    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_line_count()))]
    pub const fn line_count(&self) -> usize {
        self.line_count
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_gross_wages()))]
    pub const fn total_gross_wages(&self) -> u128 {
        self.total_gross_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_employee_withholdings()))]
    pub const fn total_employee_withholdings(&self) -> u128 {
        self.total_employee_withholdings
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_net_pay()))]
    pub const fn total_net_pay(&self) -> u128 {
        self.total_net_pay
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_employer_taxes()))]
    pub const fn total_employer_taxes(&self) -> u128 {
        self.total_employer_taxes
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_h2a_exempt_wages()))]
    pub const fn total_h2a_exempt_wages(&self) -> u128 {
        self.total_h2a_exempt_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_fica_subject_wages()))]
    pub const fn total_fica_subject_wages(&self) -> u128 {
        self.total_fica_subject_wages
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_total_employer_cost()))]
    pub const fn total_employer_cost(&self) -> u128 {
        self.total_employer_cost
    }
}

/// Validation failure returned by [`verify_tax_quote`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum TaxQuoteError {
    RateOutOfBounds,
    ExemptCarriesTax,
    TaxExceedsBasis,
    Overflow,
}

/// Proof-carrying verified bounded sales-tax quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct VerifiedTaxQuote {
    taxable_basis: u128,
    tax_amount: u128,
    rate_ppm: u32,
    gross_total: u128,
    exempt: bool,
}

#[cfg(verus_only)]
verus! {
    impl VerifiedTaxQuote {
        pub closed spec fn spec_taxable_basis(&self) -> u128 { self.taxable_basis }
        pub closed spec fn spec_tax_amount(&self) -> u128 { self.tax_amount }
        pub closed spec fn spec_rate_ppm(&self) -> u32 { self.rate_ppm }
        pub closed spec fn spec_gross_total(&self) -> u128 { self.gross_total }
        pub closed spec fn spec_exempt(&self) -> bool { self.exempt }
    }
}

impl VerifiedTaxQuote {
    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_taxable_basis()))]
    pub const fn taxable_basis(&self) -> u128 {
        self.taxable_basis
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_tax_amount()))]
    pub const fn tax_amount(&self) -> u128 {
        self.tax_amount
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_rate_ppm()))]
    pub const fn rate_ppm(&self) -> u32 {
        self.rate_ppm
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_gross_total()))]
    pub const fn gross_total(&self) -> u128 {
        self.gross_total
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_exempt()))]
    pub const fn is_exempt(&self) -> bool {
        self.exempt
    }
}

/// Verifies a single payroll register line in minor units.
#[cfg_attr(verus_only, verus_verify)]
#[cfg_attr(
    verus_only,
    verus_spec(ret =>
        ensures
            match ret {
                Ok(line) =>
                    line.well_formed()
                    && line.spec_gross_wages() == gross_wages
                    && line.spec_employee_withholdings() == employee_withholdings
                    && line.spec_net_pay() == net_pay
                    && line.spec_employer_taxes() == employer_taxes
                    && line.spec_h2a_exempt_wages() == h2a_exempt_wages
                    && (line.spec_employer_total_cost() as int)
                        == (line.spec_net_pay() as int)
                            + (line.spec_employee_withholdings() as int)
                            + (line.spec_employer_taxes() as int),
                Err(_) => true,
            }
    )
)]
pub fn verify_payroll_line(
    gross_wages: u128,
    employee_withholdings: u128,
    net_pay: u128,
    employer_taxes: u128,
    h2a_exempt_wages: u128,
) -> Result<VerifiedPayrollLine, PayrollError> {
    let wh_plus_net = match employee_withholdings.checked_add(net_pay) {
        Some(v) => v,
        None => return Err(PayrollError::Overflow),
    };
    if wh_plus_net != gross_wages {
        return Err(PayrollError::UnbalancedLine);
    }
    if h2a_exempt_wages > gross_wages {
        return Err(PayrollError::H2aExceedsGross);
    }
    let fica_subject_wages = gross_wages - h2a_exempt_wages;
    let employer_total_cost = match gross_wages.checked_add(employer_taxes) {
        Some(v) => v,
        None => return Err(PayrollError::Overflow),
    };
    Ok(VerifiedPayrollLine {
        gross_wages,
        employee_withholdings,
        net_pay,
        employer_taxes,
        h2a_exempt_wages,
        fica_subject_wages,
        employer_total_cost,
    })
}

/// Aggregates verified payroll lines and proves batch-level debit/credit conservation.
#[cfg_attr(verus_only, verus_verify)]
#[cfg_attr(
    verus_only,
    verus_spec(ret =>
        requires
            forall|k: int| 0 <= k < lines.len() ==> lines[k].well_formed(),
        ensures
            match ret {
                Ok(batch) =>
                    batch.spec_line_count() == lines.len()
                    && batch.spec_line_count() > 0
                    && batch.spec_total_employer_cost() > 0
                    && (batch.spec_total_employee_withholdings() as int) + (batch.spec_total_net_pay() as int)
                        == (batch.spec_total_gross_wages() as int)
                    && (batch.spec_total_h2a_exempt_wages() as int) + (batch.spec_total_fica_subject_wages() as int)
                        == (batch.spec_total_gross_wages() as int)
                    && (batch.spec_total_employer_cost() as int)
                        == (batch.spec_total_gross_wages() as int) + (batch.spec_total_employer_taxes() as int)
                    && (batch.spec_total_employer_cost() as int)
                        == (batch.spec_total_net_pay() as int)
                            + (batch.spec_total_employee_withholdings() as int)
                            + (batch.spec_total_employer_taxes() as int),
                Err(_) => true,
            }
    )
)]
pub fn verify_payroll_batch(lines: &[VerifiedPayrollLine]) -> Result<VerifiedPayrollBatch, PayrollError> {
    if lines.is_empty() {
        return Err(PayrollError::EmptyBatch);
    }

    let mut total_gross_wages: u128 = 0;
    let mut total_employee_withholdings: u128 = 0;
    let mut total_net_pay: u128 = 0;
    let mut total_employer_taxes: u128 = 0;
    let mut total_h2a_exempt_wages: u128 = 0;
    let mut total_fica_subject_wages: u128 = 0;
    let mut total_employer_cost: u128 = 0;

    let mut i: usize = 0;
    #[cfg_attr(
        verus_only,
        verus_spec(
            invariant
                0 <= i <= lines.len(),
                forall|k: int| 0 <= k < lines.len() ==> lines[k].well_formed(),
                (total_employee_withholdings as int) + (total_net_pay as int) == (total_gross_wages as int),
                (total_h2a_exempt_wages as int) + (total_fica_subject_wages as int) == (total_gross_wages as int),
                (total_employer_cost as int) == (total_gross_wages as int) + (total_employer_taxes as int),
            decreases lines.len() - i,
        )
    )]
    while i < lines.len() {
        let line = lines[i];
        total_gross_wages = match total_gross_wages.checked_add(line.gross_wages) {
            Some(v) => v,
            None => return Err(PayrollError::Overflow),
        };
        total_employee_withholdings =
            match total_employee_withholdings.checked_add(line.employee_withholdings) {
                Some(v) => v,
                None => return Err(PayrollError::Overflow),
            };
        total_net_pay = match total_net_pay.checked_add(line.net_pay) {
            Some(v) => v,
            None => return Err(PayrollError::Overflow),
        };
        total_employer_taxes = match total_employer_taxes.checked_add(line.employer_taxes) {
            Some(v) => v,
            None => return Err(PayrollError::Overflow),
        };
        total_h2a_exempt_wages = match total_h2a_exempt_wages.checked_add(line.h2a_exempt_wages) {
            Some(v) => v,
            None => return Err(PayrollError::Overflow),
        };
        total_fica_subject_wages =
            match total_fica_subject_wages.checked_add(line.fica_subject_wages) {
                Some(v) => v,
                None => return Err(PayrollError::Overflow),
            };
        total_employer_cost = match total_employer_cost.checked_add(line.employer_total_cost) {
            Some(v) => v,
            None => return Err(PayrollError::Overflow),
        };
        i += 1;
    }

    if total_employer_cost == 0 {
        return Err(PayrollError::NonPositiveExpense);
    }

    Ok(VerifiedPayrollBatch {
        line_count: lines.len(),
        total_gross_wages,
        total_employee_withholdings,
        total_net_pay,
        total_employer_taxes,
        total_h2a_exempt_wages,
        total_fica_subject_wages,
        total_employer_cost,
    })
}

/// Verifies a bounded sales-tax quote in minor units (rates expressed in parts-per-million,
/// where `1_000_000 == 100%`).
#[cfg_attr(verus_only, verus_verify)]
#[cfg_attr(
    verus_only,
    verus_spec(ret =>
        ensures
            match ret {
                Ok(q) =>
                    q.spec_taxable_basis() == taxable_basis
                    && q.spec_tax_amount() == tax_amount
                    && q.spec_rate_ppm() == rate_ppm
                    && q.spec_exempt() == exempt
                    && q.spec_rate_ppm() <= max_rate_ppm
                    && max_rate_ppm <= 1_000_000u32
                    && (!q.spec_exempt() || q.spec_tax_amount() == 0)
                    && q.spec_tax_amount() <= q.spec_taxable_basis()
                    && (q.spec_gross_total() as int)
                        == (q.spec_taxable_basis() as int) + (q.spec_tax_amount() as int),
                Err(_) => true,
            }
    )
)]
pub fn verify_tax_quote(
    taxable_basis: u128,
    tax_amount: u128,
    rate_ppm: u32,
    max_rate_ppm: u32,
    exempt: bool,
) -> Result<VerifiedTaxQuote, TaxQuoteError> {
    if max_rate_ppm > 1_000_000u32 || rate_ppm > max_rate_ppm {
        return Err(TaxQuoteError::RateOutOfBounds);
    }
    if exempt && tax_amount != 0 {
        return Err(TaxQuoteError::ExemptCarriesTax);
    }
    if tax_amount > taxable_basis {
        return Err(TaxQuoteError::TaxExceedsBasis);
    }
    let gross_total = match taxable_basis.checked_add(tax_amount) {
        Some(v) => v,
        None => return Err(TaxQuoteError::Overflow),
    };
    Ok(VerifiedTaxQuote {
        taxable_basis,
        tax_amount,
        rate_ppm,
        gross_total,
        exempt,
    })
}

#[cfg(all(test, not(verus_only)))]
mod tests {
    use super::*;

    #[test]
    fn payroll_line_and_batch_conserve_debit_credit_totals() {
        let l1 = verify_payroll_line(500_000, 110_000, 390_000, 38_250, 0).unwrap();
        let l2 = verify_payroll_line(200_000, 20_000, 180_000, 0, 200_000).unwrap();
        let batch = verify_payroll_batch(&[l1, l2]).unwrap();
        assert_eq!(batch.line_count(), 2);
        assert_eq!(batch.total_gross_wages(), 700_000);
        assert_eq!(batch.total_h2a_exempt_wages(), 200_000);
        assert_eq!(batch.total_fica_subject_wages(), 500_000);
        assert_eq!(batch.total_employer_cost(), 738_250);
        assert_eq!(
            batch.total_employer_cost(),
            batch.total_net_pay()
                + batch.total_employee_withholdings()
                + batch.total_employer_taxes()
        );
    }

    #[test]
    fn rejects_unbalanced_payroll_and_exempt_nonzero_tax() {
        assert_eq!(
            verify_payroll_line(100_000, 25_000, 74_999, 7_650, 0),
            Err(PayrollError::UnbalancedLine)
        );
        assert_eq!(
            verify_payroll_line(100_000, 25_000, 75_000, 7_650, 100_001),
            Err(PayrollError::H2aExceedsGross)
        );
        assert_eq!(
            verify_tax_quote(100_000, 700, 0, 200_000, true),
            Err(TaxQuoteError::ExemptCarriesTax)
        );
        assert_eq!(
            verify_tax_quote(100_000, 7_000, 250_000, 200_000, false),
            Err(TaxQuoteError::RateOutOfBounds)
        );
        let q = verify_tax_quote(100_000, 7_000, 70_000, 200_000, false).unwrap();
        assert_eq!(q.gross_total(), 107_000);
    }
}

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::calendar::FiscalPeriod;
use crate::error::{ErpError, ErpResult};
use crate::event::EventId;
use crate::money::Currency;
use crate::org::{CompanyCode, CostCenter, LotId, PartId, WbsId};
use crate::uom::Unit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    Asset,
    Liability,
    Equity,
    Revenue,
    Expense,
    ContraAsset,
    Clearing,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountCode(pub String);

impl AccountCode {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for AccountCode {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

/// Standard industrial & small-business chart-of-accounts codes shared across ledger, procure,
/// ops, sales, books, and finance.
pub mod accounts {
    // Assets (1xxx)
    pub const CASH: &str = "1100";
    pub const UNDEPOSITED_FUNDS: &str = "1120";
    pub const PROCESSOR_CLEARING: &str = "1150";
    pub const ACCOUNTS_RECEIVABLE: &str = "1200";
    pub const INTERCOMPANY_RECEIVABLE: &str = "1250";
    pub const INVENTORY_RAW: &str = "1300";
    pub const INVENTORY_WIP: &str = "1310";
    pub const INVENTORY_AT_SUBCONTRACTOR: &str = "1315";
    pub const INVENTORY_FG: &str = "1320";
    pub const INVENTORY_Q_STOCK: &str = "1330";
    pub const INVENTORY_QUARANTINE: &str = "1340";
    pub const INTERCOMPANY_IN_TRANSIT: &str = "1390";
    pub const INTERCOMPANY_INVENTORY_PROFIT_ELIM: &str = "1395";
    pub const PREPAID_EXPENSES: &str = "1400";
    pub const INPUT_VAT_RECEIVABLE: &str = "1410";
    pub const FIXED_ASSETS: &str = "1500";
    pub const ACCUMULATED_DEPRECIATION: &str = "1590";
    pub const COOP_RETAINED_EQUITY: &str = "1820";

    // Liabilities (2xxx)
    pub const CREDIT_CARD: &str = "2050";
    pub const ACCOUNTS_PAYABLE: &str = "2100";
    pub const GR_IR_CLEARING: &str = "2110";
    pub const TAX_PAYABLE: &str = "2200";
    pub const WITHHOLDING_TAX_PAYABLE: &str = "2220";
    pub const EMPLOYER_PAYROLL_TAX_PAYABLE: &str = "2230";
    pub const CREW_TIPS_PAYABLE: &str = "2250";
    pub const INTERCOMPANY_PAYABLE: &str = "2300";
    pub const OPERATING_LOC: &str = "2310";
    pub const DEFERRED_REVENUE: &str = "2400";
    pub const LOANS_PAYABLE: &str = "2500";

    // Equity (3xxx)
    pub const COMMON_STOCK: &str = "3000";
    pub const RETAINED_EARNINGS: &str = "3100";
    pub const CTA_FX_TRANSLATION: &str = "3200";
    pub const OWNERS_DRAW: &str = "3300";

    // Revenue (4xxx)
    pub const PRODUCT_REVENUE: &str = "4000";
    pub const INTERCOMPANY_REVENUE: &str = "4050";
    pub const ETO_PROJECT_REVENUE: &str = "4100";
    pub const COOP_PATRONAGE_DIVIDENDS: &str = "4130";
    pub const CCC_COMMODITY_LOANS: &str = "4150";
    pub const SPARE_PARTS_REVENUE: &str = "4200";
    pub const SERVICE_REVENUE: &str = "4300";
    pub const TIPS_REVENUE: &str = "4350";
    pub const FORM_4797_SEC_1231_GAIN_LOSS: &str = "4910";
    pub const FORM_4797_SEC_1245_RECAPTURE: &str = "4920";

    // Cost of Goods Sold & Direct Production Costs (5xxx)
    pub const COGS: &str = "5000";
    pub const SUBCONTRACT_COGS: &str = "5020";
    pub const INTERCOMPANY_COGS: &str = "5050";
    pub const INTERCOMPANY_SELLER_COGS: &str = "5055";
    pub const PURCHASE_PRICE_VARIANCE: &str = "5100";
    pub const MFG_USAGE_VARIANCE: &str = "5110";
    pub const SCRAP_CYCLE_VARIANCE: &str = "5120";
    pub const DIRECT_LABOR_APPLIED: &str = "5200";
    pub const MACHINE_OVERHEAD_APPLIED: &str = "5210";
    pub const PAYROLL_EXPENSE: &str = "5300";
    pub const WARRANTY_RMA_EXPENSE: &str = "5620";

    // Operating Expenses & Financial Items (6xxx)
    pub const FX_REALIZED_GAIN_LOSS: &str = "6100";
    pub const FX_UNREALIZED_GAIN_LOSS: &str = "6110";
    pub const PAYMENT_PROCESSING_FEES: &str = "6200";
    pub const BANK_FEES: &str = "6210";
    pub const RENT_LEASE_EXPENSE: &str = "6300";
    pub const SOFTWARE_SAAS_EXPENSE: &str = "6310";
    pub const OFFICE_SHOP_SUPPLIES: &str = "6320";
    pub const SHIPPING_FREIGHT_EXPENSE: &str = "6330";
    pub const INSURANCE_EXPENSE: &str = "6340";
    pub const UTILITIES_EXPENSE: &str = "6350";
    pub const OUTSIDE_SERVICES_EXPENSE: &str = "6360";
    pub const REPAIRS_MAINTENANCE_EXPENSE: &str = "6370";
    pub const FUEL_OIL_EXPENSE: &str = "6400";
    pub const DEPRECIATION_EXPENSE: &str = "6520";
    pub const INTEREST_EXPENSE: &str = "6550";
}

/// Analytical reporting dimensions for journal postings (class, farm enterprise/field tract,
/// service job/property/crew, tax line hint, SAP Universal Journal `ACDOCA` fields, and
/// extensible custom key/value tags).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionTags {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_tract: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    /// SAP Universal Journal Ledger (`RLDNR`, e.g. `"0L"` IFRS, `"2L"` US GAAP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<String>,
    /// SAP Profit Center (`PRCTR`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    /// SAP Reporting Segment (`SEGMENT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    /// SAP Accounting Document Type (`BLART`, e.g. `"KR"`, `"KZ"`, `"SA"`, `"RE"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_type: Option<String>,
    /// SAP Transaction/Event Key (`KTOSL`, e.g. `"WRX"`, `"BSX"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_key: Option<String>,
    /// SAP Clearing Document Number (`AUGBL`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_doc: Option<String>,
    /// SAP Clearing Date (`AUGDT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_date: Option<NaiveDate>,
    /// SAP Residual Item Invoice Reference (`REBZG`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_ref: Option<String>,
    /// SAP Purchasing Document Number (`EBELN`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_number: Option<String>,
    /// SAP Purchasing Document Item (`EBELP`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_line: Option<String>,
    /// SAP Group Currency (`RKCUR`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_currency: Option<Currency>,
    /// SAP Group Currency Debit (`KSL` debit).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub group_debit: Option<Decimal>,
    /// SAP Group Currency Credit (`KSL` credit).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub group_credit: Option<Decimal>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom: BTreeMap<String, String>,
}

impl DimensionTags {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.class.is_none()
            && self.enterprise.is_none()
            && self.field_tract.is_none()
            && self.job_id.is_none()
            && self.property_id.is_none()
            && self.crew_id.is_none()
            && self.tax_line_hint.is_none()
            && self.ledger.is_none()
            && self.profit_center.is_none()
            && self.segment.is_none()
            && self.doc_type.is_none()
            && self.tx_key.is_none()
            && self.clearing_doc.is_none()
            && self.clearing_date.is_none()
            && self.residual_ref.is_none()
            && self.po_number.is_none()
            && self.po_line.is_none()
            && self.group_currency.is_none()
            && self.group_debit.is_none()
            && self.group_credit.is_none()
            && self.custom.is_empty()
    }

    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.class = Some(class.into());
        self
    }

    pub fn with_enterprise(mut self, enterprise: impl Into<String>) -> Self {
        self.enterprise = Some(enterprise.into());
        self
    }

    pub fn with_field_tract(mut self, field_tract: impl Into<String>) -> Self {
        self.field_tract = Some(field_tract.into());
        self
    }

    pub fn with_job_id(mut self, job_id: impl Into<String>) -> Self {
        self.job_id = Some(job_id.into());
        self
    }

    pub fn with_property_id(mut self, property_id: impl Into<String>) -> Self {
        self.property_id = Some(property_id.into());
        self
    }

    pub fn with_crew_id(mut self, crew_id: impl Into<String>) -> Self {
        self.crew_id = Some(crew_id.into());
        self
    }

    pub fn with_tax_line_hint(mut self, tax_line_hint: impl Into<String>) -> Self {
        self.tax_line_hint = Some(tax_line_hint.into());
        self
    }

    pub fn with_ledger(mut self, ledger: impl Into<String>) -> Self {
        self.ledger = Some(ledger.into());
        self
    }

    pub fn with_profit_center(mut self, profit_center: impl Into<String>) -> Self {
        self.profit_center = Some(profit_center.into());
        self
    }

    pub fn with_segment(mut self, segment: impl Into<String>) -> Self {
        self.segment = Some(segment.into());
        self
    }

    pub fn with_doc_type(mut self, doc_type: impl Into<String>) -> Self {
        self.doc_type = Some(doc_type.into());
        self
    }

    pub fn with_tx_key(mut self, tx_key: impl Into<String>) -> Self {
        self.tx_key = Some(tx_key.into());
        self
    }

    pub fn with_clearing_doc(mut self, clearing_doc: impl Into<String>) -> Self {
        self.clearing_doc = Some(clearing_doc.into());
        self
    }

    pub fn with_clearing_date(mut self, clearing_date: NaiveDate) -> Self {
        self.clearing_date = Some(clearing_date);
        self
    }

    pub fn with_residual_ref(mut self, residual_ref: impl Into<String>) -> Self {
        self.residual_ref = Some(residual_ref.into());
        self
    }

    pub fn with_po_number(mut self, po_number: impl Into<String>) -> Self {
        self.po_number = Some(po_number.into());
        self
    }

    pub fn with_po_line(mut self, po_line: impl Into<String>) -> Self {
        self.po_line = Some(po_line.into());
        self
    }

    pub fn with_po_ref(mut self, po_number: impl Into<String>, po_line: Option<String>) -> Self {
        self.po_number = Some(po_number.into());
        self.po_line = po_line;
        self
    }

    pub fn with_group_currency(mut self, group_currency: Currency) -> Self {
        self.group_currency = Some(group_currency);
        self
    }

    pub fn with_group_debit(mut self, group_debit: Decimal) -> Self {
        self.group_debit = Some(group_debit);
        self
    }

    pub fn with_group_credit(mut self, group_credit: Decimal) -> Self {
        self.group_credit = Some(group_credit);
        self
    }

    pub fn with_custom(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.custom.insert(key.into(), value.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLine {
    pub account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_credit: Decimal,
    pub functional_currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    pub memo: String,
}

impl JournalLine {
    pub fn debit(
        account: impl Into<AccountCode>,
        amount: Decimal,
        currency: Currency,
        memo: impl Into<String>,
    ) -> Self {
        Self {
            account: account.into(),
            debit: amount,
            credit: Decimal::ZERO,
            currency,
            functional_debit: amount,
            functional_credit: Decimal::ZERO,
            functional_currency: currency,
            cost_center: None,
            wbs: None,
            partner_company: None,
            part_id: None,
            lot_id: None,
            dimensions: None,
            memo: memo.into(),
        }
    }

    pub fn credit(
        account: impl Into<AccountCode>,
        amount: Decimal,
        currency: Currency,
        memo: impl Into<String>,
    ) -> Self {
        Self {
            account: account.into(),
            debit: Decimal::ZERO,
            credit: amount,
            currency,
            functional_debit: Decimal::ZERO,
            functional_credit: amount,
            functional_currency: currency,
            cost_center: None,
            wbs: None,
            partner_company: None,
            part_id: None,
            lot_id: None,
            dimensions: None,
            memo: memo.into(),
        }
    }

    pub fn with_functional(mut self, functional_currency: Currency, fx_rate: Decimal) -> Self {
        let dp = functional_currency.minor_units();
        self.functional_currency = functional_currency;
        self.functional_debit = (self.debit * fx_rate).round_dp(dp);
        self.functional_credit = (self.credit * fx_rate).round_dp(dp);
        self
    }

    pub fn try_with_functional(
        mut self,
        functional_currency: Currency,
        fx_rate: Decimal,
    ) -> ErpResult<Self> {
        let dp = functional_currency.minor_units();
        self.functional_currency = functional_currency;
        self.functional_debit = self
            .debit
            .checked_mul(fx_rate)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "functional debit numeric overflow converting {} {} at rate {} to {}",
                    self.debit, self.currency, fx_rate, functional_currency
                ))
            })?
            .round_dp(dp);
        self.functional_credit = self
            .credit
            .checked_mul(fx_rate)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "functional credit numeric overflow converting {} {} at rate {} to {}",
                    self.credit, self.currency, fx_rate, functional_currency
                ))
            })?
            .round_dp(dp);
        Ok(self)
    }

    pub fn with_wbs(mut self, wbs: Option<WbsId>) -> Self {
        self.wbs = wbs;
        self
    }

    pub fn with_partner(mut self, partner: Option<CompanyCode>) -> Self {
        self.partner_company = partner;
        self
    }

    pub fn with_part(mut self, part: Option<PartId>, lot: Option<LotId>) -> Self {
        self.part_id = part;
        self.lot_id = lot;
        self
    }

    pub fn with_dimensions(mut self, dims: DimensionTags) -> Self {
        self.dimensions = Some(dims);
        self
    }

    pub fn ledger(&self) -> Option<&str> {
        self.dimensions.as_ref().and_then(|d| d.ledger.as_deref())
    }

    pub fn profit_center(&self) -> Option<&str> {
        self.dimensions
            .as_ref()
            .and_then(|d| d.profit_center.as_deref())
    }

    pub fn segment(&self) -> Option<&str> {
        self.dimensions.as_ref().and_then(|d| d.segment.as_deref())
    }

    pub fn doc_type(&self) -> Option<&str> {
        self.dimensions.as_ref().and_then(|d| d.doc_type.as_deref())
    }

    pub fn tx_key(&self) -> Option<&str> {
        self.dimensions.as_ref().and_then(|d| d.tx_key.as_deref())
    }

    pub fn clearing_doc(&self) -> Option<&str> {
        self.dimensions
            .as_ref()
            .and_then(|d| d.clearing_doc.as_deref())
    }

    pub fn clearing_date(&self) -> Option<NaiveDate> {
        self.dimensions.as_ref().and_then(|d| d.clearing_date)
    }

    pub fn residual_ref(&self) -> Option<&str> {
        self.dimensions
            .as_ref()
            .and_then(|d| d.residual_ref.as_deref())
    }

    pub fn po_number(&self) -> Option<&str> {
        self.dimensions
            .as_ref()
            .and_then(|d| d.po_number.as_deref())
    }

    pub fn po_line(&self) -> Option<&str> {
        self.dimensions.as_ref().and_then(|d| d.po_line.as_deref())
    }

    pub fn po_ref(&self) -> Option<(&str, Option<&str>)> {
        let dims = self.dimensions.as_ref()?;
        let po_num = dims.po_number.as_deref()?;
        Some((po_num, dims.po_line.as_deref()))
    }

    pub fn group_currency(&self) -> Option<Currency> {
        self.dimensions.as_ref().and_then(|d| d.group_currency)
    }

    pub fn group_debit(&self) -> Option<Decimal> {
        self.dimensions.as_ref().and_then(|d| d.group_debit)
    }

    pub fn group_credit(&self) -> Option<Decimal> {
        self.dimensions.as_ref().and_then(|d| d.group_credit)
    }
}

/// Canonical Universal Journal Entry (`ACDOCA` equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub id: String,
    pub company: CompanyCode,
    pub posting_date: NaiveDate,
    pub document_date: NaiveDate,
    pub period: FiscalPeriod,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<EventId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses_entry_id: Option<String>,
    pub lines: Vec<JournalLine>,
    pub posted_by: String,
}

impl JournalEntry {
    /// Returns the SAP Universal Journal ledger code (`RLDNR`, e.g. `"0L"` or `"2L"`),
    /// defaulting to `"0L"` (leading ledger) when untagged.
    pub fn ledger(&self) -> &str {
        self.lines
            .iter()
            .find_map(|l| l.dimensions.as_ref().and_then(|d| d.ledger.as_deref()))
            .unwrap_or("0L")
    }

    /// Stamps `RLDNR` ledger code onto every line's [`DimensionTags`].
    pub fn with_ledger(mut self, rldnr: impl Into<String>) -> Self {
        let rldnr = rldnr.into();
        for line in &mut self.lines {
            let dims = line.dimensions.get_or_insert_with(DimensionTags::default);
            dims.ledger = Some(rldnr.clone());
        }
        self
    }

    pub fn validate_balanced(&self) -> ErpResult<()> {
        let _posting = self.verify_balanced_posting()?;
        Ok(())
    }

    /// Verify both transaction-currency and functional-currency balance through the
    /// Verus-checked kernel, returning its proof-carrying [`bomcad_erp_kernel::journal::BalancedPosting`].
    pub fn verify_balanced_posting(
        &self,
    ) -> ErpResult<(
        bomcad_erp_kernel::journal::BalancedPosting,
        bomcad_erp_kernel::journal::BalancedPosting,
    )> {
        if self.lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "journal entry '{}' has no lines",
                self.id
            )));
        }
        for line in &self.lines {
            if line.debit < Decimal::ZERO
                || line.credit < Decimal::ZERO
                || line.functional_debit < Decimal::ZERO
                || line.functional_credit < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "journal entry '{}' contains negative debit/credit; use opposite side or reversal",
                    self.id
                )));
            }
        }
        let tx = verify_decimal_sides(
            &self.id,
            self.lines.iter().map(|l| (l.currency, l.debit, l.credit)),
            false,
        )?;
        let func = verify_decimal_sides(
            &self.id,
            self.lines
                .iter()
                .map(|l| (l.functional_currency, l.functional_debit, l.functional_credit)),
            true,
        )?;
        Ok((tx, func))
    }

    pub fn reversal(&self, reversal_id: impl Into<String>, posting_date: NaiveDate, actor: impl Into<String>) -> Self {
        let reversed_lines = self
            .lines
            .iter()
            .map(|l| JournalLine {
                account: l.account.clone(),
                debit: l.credit,
                credit: l.debit,
                currency: l.currency,
                functional_debit: l.functional_credit,
                functional_credit: l.functional_debit,
                functional_currency: l.functional_currency,
                cost_center: l.cost_center.clone(),
                wbs: l.wbs.clone(),
                partner_company: l.partner_company.clone(),
                part_id: l.part_id.clone(),
                lot_id: l.lot_id.clone(),
                dimensions: l.dimensions.clone().map(|mut d| {
                    std::mem::swap(&mut d.group_debit, &mut d.group_credit);
                    d
                }),
                memo: format!("REVERSAL: {}", l.memo),
            })
            .collect();
        Self {
            id: reversal_id.into(),
            company: self.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("REV:{}", self.reference),
            source_event_id: None,
            reverses_entry_id: Some(self.id.clone()),
            lines: reversed_lines,
            posted_by: actor.into(),
        }
    }
}

fn format_scaled_u128(units: u128, scale: u32) -> String {
    if let Ok(m) = i128::try_from(units)
        && let Ok(d) = Decimal::try_from_i128_with_scale(m, scale)
    {
        return d.normalize().to_string();
    }
    if scale == 0 {
        return units.to_string();
    }
    let s = units.to_string();
    let sc = scale as usize;
    if s.len() <= sc {
        format!("0.{}{}", "0".repeat(sc - s.len()), s)
    } else {
        let split = s.len() - sc;
        format!("{}.{}", &s[..split], &s[split..])
    }
}

fn verify_decimal_sides(
    entry_id: &str,
    rows: impl Iterator<Item = (Currency, Decimal, Decimal)>,
    functional: bool,
) -> ErpResult<bomcad_erp_kernel::journal::BalancedPosting> {
    use bomcad_erp_kernel::journal::{JournalAmount, JournalError, verify_balanced};

    let collected: Vec<(Currency, Decimal, Decimal)> = rows
        .map(|(c, d, cr)| (c, d.normalize(), cr.normalize()))
        .collect();
    let mut currencies: Vec<Currency> = Vec::new();
    let mut scales: Vec<u32> = Vec::new();
    for &(ccy, d, cr) in &collected {
        let line_scale = d.scale().max(cr.scale());
        if let Some(pos) = currencies.iter().position(|c| *c == ccy) {
            scales[pos] = scales[pos].max(line_scale);
        } else {
            currencies.push(ccy);
            scales.push(line_scale);
        }
    }

    let kind_label = if functional { "functional " } else { "" };
    let mut dec_totals: Vec<(Decimal, Decimal)> = vec![(Decimal::ZERO, Decimal::ZERO); currencies.len()];
    let mut kernel_lines = Vec::with_capacity(collected.len());
    for &(ccy, d, cr) in &collected {
        let idx = currencies
            .iter()
            .position(|c| *c == ccy)
            .expect("currency registered");
        dec_totals[idx].0 = dec_totals[idx].0.checked_add(d).ok_or_else(|| {
            ErpError::Validation(format!(
                "journal entry '{entry_id}' {kind_label}debit total numeric overflow in {ccy}"
            ))
        })?;
        dec_totals[idx].1 = dec_totals[idx].1.checked_add(cr).ok_or_else(|| {
            ErpError::Validation(format!(
                "journal entry '{entry_id}' {kind_label}credit total numeric overflow in {ccy}"
            ))
        })?;
        let scale = scales[idx];
        let to_u128 = |val: Decimal, side: &str| -> ErpResult<u128> {
            let factor = 10u128.checked_pow(scale - val.scale()).ok_or_else(|| {
                ErpError::Validation(format!(
                    "journal entry '{entry_id}' {kind_label}{side} total numeric overflow in {ccy}"
                ))
            })?;
            val.mantissa()
                .unsigned_abs()
                .checked_mul(factor)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "journal entry '{entry_id}' {kind_label}{side} total numeric overflow in {ccy}"
                    ))
                })
        };
        kernel_lines.push(JournalAmount {
            currency_id: idx as u32,
            debit: to_u128(d, "debit")?,
            credit: to_u128(cr, "credit")?,
        });
    }

    match verify_balanced(&kernel_lines) {
        Ok(posting) => {
            debug_assert_eq!(posting.line_count(), kernel_lines.len());
            debug_assert_eq!(posting.currency_count(), currencies.len());
            Ok(posting)
        }
        Err(JournalError::Empty) => Err(ErpError::Validation(format!(
            "journal entry '{entry_id}' has no lines"
        ))),
        Err(JournalError::Overflow { currency_id }) => {
            let ccy = currencies[currency_id as usize];
            Err(ErpError::Validation(format!(
                "journal entry '{entry_id}' {kind_label}total numeric overflow in {ccy}"
            )))
        }
        Err(JournalError::Unbalanced {
            currency_id,
            debits,
            credits,
        }) => {
            let idx = currency_id as usize;
            let ccy = currencies[idx];
            let scale = scales[idx];
            Err(ErpError::UnbalancedJournal {
                entry_id: entry_id.to_string(),
                debits: format_scaled_u128(debits, scale),
                credits: format_scaled_u128(credits, scale),
                currency: if functional {
                    format!("{ccy} (functional)")
                } else {
                    ccy.to_string()
                },
            })
        }
    }
}

// ============================================================================
// Canonical TaxInvoice & Pluggable CompliancePack / EInvoiceTransport Contract
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceKind {
    Standard,
    CreditNote,
    Intercompany,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyTaxInfo {
    pub legal_name: String,
    /// US EIN, German USt-IdNr (e.g. DE123456789), or Mexican RFC (e.g. VTM200101AB1).
    pub tax_id: String,
    pub country_iso2: String,
    pub postal_code: String,
    pub state: String,
    pub city: String,
    pub street: String,
    /// SAT `RegimenFiscal` (e.g. "601") or jurisdiction tax regime code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_regime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Peppol / Leitweg-ID / EAS endpoint identifier for EN 16931 / XRechnung.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub electronic_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub electronic_scheme: Option<String>,
    /// US sales tax exemption certificate ID, if exempt (e.g. resale/manufacturing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxInvoiceLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    /// SAT `ClaveProdServ` (8-digit UNSPSC, e.g. "26121600") or commodity code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    /// Tax category code (e.g. EN 16931 "S"/"AE"/"E"/"Z", SAT ObjetoImp "02").
    pub tax_category: String,
    /// Tax rate as decimal fraction (e.g. 0.19 for 19% DE USt, 0.16 for 16% MX IVA).
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    /// Optional withholding tax rate (e.g. MX retención IVA/ISR).
    #[serde(with = "rust_decimal::serde::str")]
    pub withholding_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub withholding_amount: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxInvoice {
    pub invoice_id: String,
    pub company: CompanyCode,
    pub series: String,
    pub folio: String,
    pub kind: InvoiceKind,
    pub issue_datetime: DateTime<Utc>,
    pub due_date: NaiveDate,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub seller: PartyTaxInfo,
    pub buyer: PartyTaxInfo,
    pub payment_terms: String,
    /// SAT `MetodoPago` ("PUE"/"PPD") or payment method label.
    pub payment_method: String,
    /// SAT `FormaPago` ("03" Transferencia) or UNTDID 4461 code ("30"/"58").
    pub payment_form: String,
    /// SAT `UsoCFDI` (e.g. "G01", "G03") or buyer reference / Leitweg-ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_reference: Option<String>,
    /// SAT `Exportacion` ("01" No aplica, "02" Definitiva).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_code: Option<String>,
    pub lines: Vec<TaxInvoiceLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub withholding_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_so: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxBreakdownLine {
    pub jurisdiction: String,
    pub tax_type: String,
    pub category: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_base: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub reverse_charge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxCalculationResult {
    pub jurisdiction: String,
    pub breakdown: Vec<TaxBreakdownLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_withholding: Decimal,
    pub exempt_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub valid: bool,
    pub validator: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceArtifact {
    pub format: String,
    pub filename: String,
    pub mime_type: String,
    pub content: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digital_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<ValidationReport>,
}

/// Jurisdiction-specific tax calculation, e-invoice serialization, and real schema validation.
pub trait CompliancePack: Send + Sync {
    fn jurisdiction_code(&self) -> &str;
    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult>;
    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact>;
    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport>;
}

/// Pluggable transport for stamping / delivering e-invoices (SAT PAC timbrado, Peppol Access Point, etc.).
pub trait EInvoiceTransport: Send + Sync {
    fn name(&self) -> &str;
    fn submit(&self, artifact: ComplianceArtifact) -> ErpResult<ComplianceArtifact>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sap_universal_journal_dimension_tags_and_accessors() {
        let clear_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let dims = DimensionTags::new()
            .with_ledger("2L")
            .with_profit_center("PC-PUMPS")
            .with_segment("SEG-IND")
            .with_doc_type("KR")
            .with_tx_key("WRX")
            .with_clearing_doc("5100000123")
            .with_clearing_date(clear_date)
            .with_residual_ref("5100000099")
            .with_po_ref("4500088104", Some("00010".to_string()))
            .with_group_currency(Currency::USD)
            .with_group_debit(Decimal::new(108_500, 2))
            .with_group_credit(Decimal::ZERO);

        assert!(!dims.is_empty());
        let encoded = serde_json::to_string(&dims).unwrap();
        let decoded: DimensionTags = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, dims);

        let date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let dr = JournalLine::debit(
            accounts::GR_IR_CLEARING,
            Decimal::new(100_000, 2),
            Currency::EUR,
            "WRX clearing",
        )
        .with_dimensions(dims);
        let cr = JournalLine::credit(
            accounts::ACCOUNTS_PAYABLE,
            Decimal::new(100_000, 2),
            Currency::EUR,
            "Vendor invoice",
        )
        .with_dimensions(
            DimensionTags::new()
                .with_group_currency(Currency::USD)
                .with_group_debit(Decimal::ZERO)
                .with_group_credit(Decimal::new(108_500, 2)),
        );

        assert_eq!(dr.profit_center(), Some("PC-PUMPS"));
        assert_eq!(dr.segment(), Some("SEG-IND"));
        assert_eq!(dr.doc_type(), Some("KR"));
        assert_eq!(dr.tx_key(), Some("WRX"));
        assert_eq!(dr.clearing_doc(), Some("5100000123"));
        assert_eq!(dr.clearing_date(), Some(clear_date));
        assert_eq!(dr.residual_ref(), Some("5100000099"));
        assert_eq!(dr.po_ref(), Some(("4500088104", Some("00010"))));
        assert_eq!(dr.group_currency(), Some(Currency::USD));
        assert_eq!(dr.group_debit(), Some(Decimal::new(108_500, 2)));
        assert_eq!(dr.group_credit(), Some(Decimal::ZERO));

        let untagged = JournalEntry {
            id: "JE-SAP-0".into(),
            company: CompanyCode::from("2000"),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: "DOC-0".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, Decimal::from(10), Currency::USD, "Dr"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, Decimal::from(10), Currency::USD, "Cr"),
            ],
            posted_by: "sap".into(),
        };
        assert_eq!(untagged.ledger(), "0L");

        let tagged = untagged.with_ledger("2L");
        assert_eq!(tagged.ledger(), "2L");
        assert_eq!(tagged.lines[0].ledger(), Some("2L"));
        assert_eq!(tagged.lines[1].ledger(), Some("2L"));

        let je = JournalEntry {
            id: "JE-SAP-1".into(),
            company: CompanyCode::from("2000"),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: "DOC-1".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![dr, cr],
            posted_by: "sap".into(),
        };
        assert_eq!(je.ledger(), "2L");
        let rev = je.reversal("JE-SAP-1-REV", date, "sap");
        assert_eq!(rev.lines[0].group_debit(), Some(Decimal::ZERO));
        assert_eq!(rev.lines[0].group_credit(), Some(Decimal::new(108_500, 2)));
        assert_eq!(rev.lines[1].group_debit(), Some(Decimal::new(108_500, 2)));
        assert_eq!(rev.lines[1].group_credit(), Some(Decimal::ZERO));
    }
}

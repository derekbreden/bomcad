//! Fixed assets, depreciation (MACRS/Sec 179/Straight-Line), Form 4797 dispositions,
//! loan & operating LOC amortization, and IRS 1099-NEC / 1099-MISC (Box 1 Rent) tracking.

mod assets;
mod disposal;
mod forms_1099;
mod loans;
mod payments;
pub use assets::*;
pub use disposal::*;
pub use forms_1099::*;
pub use loans::*;
pub use payments::{
    CheckbookSource, LinkLoanPaymentsRequest, LoanSummary, link_loan_payments, list_loan_draws,
    list_loan_draws_as_of, list_loan_payments, list_loan_payments_as_of, list_loans,
    loan_summaries, loan_summaries_as_of,
};

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Currency, DimensionTags, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts,
};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, load_accounts_catalog,
    require_active_account, resolve_account_by_role, small_biz_accounts,
};
use crate::tax_payroll::ensure_system_books_account;
use crate::types::{ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy};
use crate::workspace::BooksWorkspace;
use bomcad_master::{
    BusinessProfile, DepreciationMethod as MasterDepreciationMethod,
    FixedAssetRecord as MasterFixedAssetRecord, FixedAssetStatus as MasterFixedAssetStatus,
    LivestockClass as MasterLivestockClass, LoanKind as MasterLoanKind,
    LoanRecord as MasterLoanRecord, LoanStatus as MasterLoanStatus, MasterStore,
    PaymentFrequency as MasterPaymentFrequency,
};

/// Rounds a monetary decimal to the currency's minor units and normalizes `-0.00` to positive `0.00`.
#[inline]
fn norm_ccy(amount: Decimal, currency: Currency) -> Decimal {
    let rounded = round_ccy(amount, currency);
    if rounded.is_zero() {
        Decimal::new(0, currency.minor_units())
    } else {
        rounded
    }
}

/// Other-income account credited on short-term Form 4797 Part II ordinary gain.
pub const GAIN_ON_ASSET_DISPOSAL_ACCOUNT: &str = "4900";
/// Other-expense account debited on net loss from fixed asset / breeding livestock disposal (Form 4797).
pub const LOSS_ON_ASSET_DISPOSAL_ACCOUNT: &str = "6590";
/// Feeder/market livestock sales account (Schedule F Part I Line 1a).
pub const FEEDER_LIVESTOCK_SALES_ACCOUNT: &str = "4110";
/// Cost of feeder/market livestock bought for resale (Schedule F Part I Line 1b).
pub const FEEDER_LIVESTOCK_COGS_ACCOUNT: &str = accounts::COGS;
/// IRS statutory 1099-NEC / 1099-MISC Box 1 reporting threshold through tax year 2025 ($600.00).
pub const IRS_1099_THRESHOLD_CENTS: i64 = 60_000;
/// IRS statutory 1099-NEC / 1099-MISC Box 1 reporting threshold for tax year 2026 and later ($2,000.00).
pub const IRS_1099_THRESHOLD_2026_CENTS: i64 = 200_000;

/// Returns the IRS Form 1099-NEC / 1099-MISC Box 1 reporting threshold for `tax_year`:
/// `$2,000.00` for tax years `>= 2026` and `$600.00` for tax years `<= 2025`.
pub fn form_1099_threshold(tax_year: i32) -> Decimal {
    if tax_year >= 2026 {
        Decimal::new(IRS_1099_THRESHOLD_2026_CENTS, 2)
    } else {
        Decimal::new(IRS_1099_THRESHOLD_CENTS, 2)
    }
}

// Official IRS Publication 946, Appendix A, Table A-1 (GDS Half-Year Convention) percentages.
// Every table sums to exactly 100.000% (1.00000).
const MACRS_3_HY: &[&str] = &["0.3333", "0.4445", "0.1481", "0.0741"];
const MACRS_5_HY: &[&str] = &["0.2000", "0.3200", "0.1920", "0.1152", "0.1152", "0.0576"];
const MACRS_7_HY: &[&str] = &[
    "0.1429", "0.2449", "0.1749", "0.1249", "0.0893", "0.0892", "0.0893", "0.0446",
];
const MACRS_10_HY: &[&str] = &[
    "0.1000", "0.1800", "0.1440", "0.1152", "0.0922", "0.0737", "0.0655", "0.0655", "0.0656",
    "0.0655", "0.0328",
];
// Official IRS Publication 946, Appendix A, Table A-8 (10-year GDS Straight-Line Half-Year;
// mandatory for fruit- and nut-bearing trees and vines under 26 U.S.C. § 168(b)(3)(E) & (e)(3)(D)).
const MACRS_10_SL_HY: &[&str] = &[
    "0.0500", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000",
    "0.1000", "0.0500",
];
const MACRS_15_HY: &[&str] = &[
    "0.0500", "0.0950", "0.0855", "0.0770", "0.0693", "0.0623", "0.0590", "0.0590", "0.0591",
    "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0295",
];
const MACRS_20_HY: &[&str] = &[
    "0.03750", "0.07219", "0.06677", "0.06177", "0.05713", "0.05285", "0.04888", "0.04522",
    "0.04462", "0.04461", "0.04462", "0.04461", "0.04462", "0.04461", "0.04462", "0.04461",
    "0.04462", "0.04461", "0.04462", "0.04461", "0.02231",
];

// Official IRS Publication 946, Appendix A, Tables A-2..A-5 (GDS Mid-Quarter Convention Q1..Q4).
const MACRS_3_MQ: [&[&str]; 4] = [
    &["0.5833", "0.2778", "0.1235", "0.0154"],
    &["0.4167", "0.3889", "0.1414", "0.0530"],
    &["0.2500", "0.5000", "0.1667", "0.0833"],
    &["0.0833", "0.6111", "0.2037", "0.1019"],
];
const MACRS_5_MQ: [&[&str]; 4] = [
    &["0.3500", "0.2600", "0.1560", "0.1101", "0.1101", "0.0138"],
    &["0.2500", "0.3000", "0.1800", "0.1137", "0.1137", "0.0426"],
    &["0.1500", "0.3400", "0.2040", "0.1224", "0.1130", "0.0706"],
    &["0.0500", "0.3800", "0.2280", "0.1368", "0.1094", "0.0958"],
];
const MACRS_7_MQ: [&[&str]; 4] = [
    &["0.2500", "0.2143", "0.1531", "0.1093", "0.0875", "0.0874", "0.0875", "0.0109"],
    &["0.1785", "0.2347", "0.1676", "0.1197", "0.0887", "0.0887", "0.0887", "0.0334"],
    &["0.1071", "0.2551", "0.1822", "0.1302", "0.0930", "0.0885", "0.0886", "0.0553"],
    &["0.0357", "0.2755", "0.1968", "0.1406", "0.1004", "0.0873", "0.0873", "0.0764"],
];
const MACRS_10_MQ: [&[&str]; 4] = [
    &["0.1750", "0.1650", "0.1320", "0.1056", "0.0845", "0.0676", "0.0655", "0.0655", "0.0656", "0.0655", "0.0082"],
    &["0.1250", "0.1750", "0.1400", "0.1120", "0.0896", "0.0717", "0.0655", "0.0655", "0.0656", "0.0655", "0.0246"],
    &["0.0750", "0.1850", "0.1480", "0.1184", "0.0947", "0.0758", "0.0655", "0.0655", "0.0656", "0.0655", "0.0410"],
    &["0.0250", "0.1950", "0.1560", "0.1248", "0.0998", "0.0799", "0.0655", "0.0655", "0.0656", "0.0655", "0.0574"],
];
// Official IRS Publication 946, Appendix A, Tables A-9..A-12 (10-year GDS Straight-Line Mid-Quarter Q1..Q4).
const MACRS_10_SL_MQ: [&[&str]; 4] = [
    &["0.0875", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.0125"],
    &["0.0625", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.0375"],
    &["0.0375", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.0625"],
    &["0.0125", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.1000", "0.0875"],
];
const MACRS_15_MQ: [&[&str]; 4] = [
    &["0.0875", "0.0913", "0.0821", "0.0739", "0.0665", "0.0599", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0074"],
    &["0.0625", "0.0938", "0.0844", "0.0759", "0.0683", "0.0615", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0221"],
    &["0.0375", "0.0963", "0.0866", "0.0780", "0.0702", "0.0631", "0.0590", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0369"],
    &["0.0125", "0.0988", "0.0889", "0.0800", "0.0720", "0.0648", "0.0590", "0.0590", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0591", "0.0590", "0.0517"],
];
const MACRS_20_MQ: [&[&str]; 4] = [
    &["0.06563", "0.07000", "0.06482", "0.05996", "0.05546", "0.05130", "0.04746", "0.04459", "0.04459", "0.04459", "0.04459", "0.04460", "0.04459", "0.04460", "0.04459", "0.04460", "0.04459", "0.04460", "0.04459", "0.04460", "0.00565"],
    &["0.04688", "0.07148", "0.06612", "0.06116", "0.05658", "0.05233", "0.04841", "0.04478", "0.04463", "0.04463", "0.04463", "0.04463", "0.04463", "0.04463", "0.04462", "0.04463", "0.04462", "0.04463", "0.04462", "0.04463", "0.01673"],
    &["0.02813", "0.07289", "0.06742", "0.06237", "0.05769", "0.05336", "0.04936", "0.04566", "0.04460", "0.04460", "0.04460", "0.04460", "0.04461", "0.04460", "0.04461", "0.04460", "0.04461", "0.04460", "0.04461", "0.04460", "0.02788"],
    &["0.00938", "0.07430", "0.06872", "0.06357", "0.05880", "0.05439", "0.05031", "0.04654", "0.04458", "0.04458", "0.04458", "0.04458", "0.04458", "0.04458", "0.04458", "0.04458", "0.04458", "0.04459", "0.04458", "0.04459", "0.03901"],
];

// Official IRS Publication 946, Appendix A, Table A-14 (150% Declining Balance, Half-Year Convention)
// required/selectable for farm property under IRC § 168(b)(2)(B). Every table sums to exact 1.0000.
// (15-yr and 20-yr GDS already use 150% DB under IRC § 168(b)(2)(A) and share MACRS_15_HY / MACRS_20_HY.)
const MACRS_3_150DB_HY: &[&str] = &["0.2500", "0.3750", "0.2500", "0.1250"];
const MACRS_5_150DB_HY: &[&str] = &["0.1500", "0.2550", "0.1785", "0.1666", "0.1666", "0.0833"];
const MACRS_7_150DB_HY: &[&str] = &[
    "0.1071", "0.1913", "0.1503", "0.1225", "0.1225", "0.1225", "0.1225", "0.0613",
];
const MACRS_10_150DB_HY: &[&str] = &[
    "0.0750", "0.1388", "0.1179", "0.1002", "0.0874", "0.0874", "0.0874", "0.0874", "0.0874",
    "0.0874", "0.0437",
];

// Official IRS Publication 946, Appendix A, Tables A-15..A-18 (150% DB Mid-Quarter Q1..Q4).
// Every table sums to exact 1.0000.
const MACRS_3_150DB_MQ: [&[&str]; 4] = [
    &["0.4375", "0.2813", "0.2500", "0.0312"],
    &["0.3125", "0.3438", "0.2500", "0.0937"],
    &["0.1875", "0.4063", "0.2500", "0.1562"],
    &["0.0625", "0.4688", "0.2500", "0.2187"],
];
const MACRS_5_150DB_MQ: [&[&str]; 4] = [
    &["0.2625", "0.2213", "0.1652", "0.1652", "0.1652", "0.0206"],
    &["0.1875", "0.2438", "0.1706", "0.1676", "0.1676", "0.0629"],
    &["0.1125", "0.2663", "0.1864", "0.1657", "0.1657", "0.1034"],
    &["0.0375", "0.2888", "0.2021", "0.1640", "0.1640", "0.1436"],
];
const MACRS_7_150DB_MQ: [&[&str]; 4] = [
    &["0.1875", "0.1741", "0.1368", "0.1216", "0.1216", "0.1216", "0.1216", "0.0152"],
    &["0.1339", "0.1856", "0.1458", "0.1222", "0.1222", "0.1222", "0.1222", "0.0459"],
    &["0.0804", "0.1971", "0.1548", "0.1228", "0.1228", "0.1228", "0.1228", "0.0765"],
    &["0.0268", "0.2085", "0.1639", "0.1287", "0.1218", "0.1218", "0.1218", "0.1067"],
];
const MACRS_10_150DB_MQ: [&[&str]; 4] = [
    &["0.1313", "0.1303", "0.1108", "0.0942", "0.0871", "0.0871", "0.0871", "0.0871", "0.0871", "0.0871", "0.0108"],
    &["0.0938", "0.1359", "0.1155", "0.0982", "0.0873", "0.0873", "0.0873", "0.0873", "0.0873", "0.0873", "0.0328"],
    &["0.0563", "0.1416", "0.1203", "0.1023", "0.0875", "0.0875", "0.0875", "0.0875", "0.0875", "0.0875", "0.0545"],
    &["0.0188", "0.1472", "0.1251", "0.1063", "0.0904", "0.0872", "0.0872", "0.0872", "0.0872", "0.0872", "0.0762"],
];

/// Selectable federal depreciation tax regime for IRC § 179 and IRC § 168(k) Bonus Depreciation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepreciationTaxRegime {
    /// TCJA phase-down baseline (2025: 40% bonus, $1,250,000 §179; 2026: 20% bonus, $1,290,000 §179).
    #[serde(alias = "tcja", alias = "tcja_2017", alias = "tcja_phase_down")]
    TcjaPhaseDown,
    /// OBBBA (2025) restored 100% bonus depreciation (after Jan 19, 2025) and $2,500,000 §179 limit ($4,000,000 phaseout).
    #[default]
    #[serde(alias = "obbba", alias = "obbba_2025", alias = "2025_obbba")]
    Obbba2025,
}

impl DepreciationTaxRegime {
    /// Default statutory federal depreciation regime for `tax_year`: OBBBA for 2025+ and TCJA prior to 2025.
    pub fn default_for_year(tax_year: i32) -> Self {
        if tax_year >= 2025 {
            Self::Obbba2025
        } else {
            Self::TcjaPhaseDown
        }
    }
}

/// Statutory IRC § 168(k) Bonus Depreciation phase-down rate by in-service tax year (TCJA baseline).
pub fn statutory_bonus_depreciation_rate(tax_year: i32) -> Decimal {
    match tax_year {
        ..=2022 => Decimal::new(100, 2),
        2023 => Decimal::new(80, 2),
        2024 => Decimal::new(60, 2),
        2025 => Decimal::new(40, 2),
        2026 => Decimal::new(20, 2),
        _ => Decimal::ZERO,
    }
}

/// Statutory IRC § 168(k) Bonus Depreciation rate under the selected [`DepreciationTaxRegime`].
pub fn statutory_bonus_depreciation_rate_for_regime(
    tax_year: i32,
    regime: DepreciationTaxRegime,
) -> Decimal {
    match regime {
        DepreciationTaxRegime::TcjaPhaseDown => statutory_bonus_depreciation_rate(tax_year),
        DepreciationTaxRegime::Obbba2025 => {
            if tax_year >= 2025 {
                Decimal::new(100, 2)
            } else {
                statutory_bonus_depreciation_rate(tax_year)
            }
        }
    }
}

/// Statutory IRC § 168(k) Bonus Depreciation rate for an asset placed in service on
/// `in_service_date`, optionally acquired under a separate binding contract date `acquisition_date`.
/// Under OBBBA (2025), 100% bonus depreciation applies only when property is both acquired and
/// placed in service after January 19, 2025 (`> 2025-01-19`). Property acquired on or before
/// `2025-01-19` falls back to the TCJA phase-down schedule for its placed-in-service tax year.
pub fn statutory_bonus_depreciation_rate_for_dates(
    in_service_date: NaiveDate,
    acquisition_date: Option<NaiveDate>,
    regime: DepreciationTaxRegime,
) -> Decimal {
    let obbba_cutoff = NaiveDate::from_ymd_opt(2025, 1, 19).expect("valid OBBBA cutoff date");
    let effective_acq = acquisition_date.unwrap_or(in_service_date);
    match regime {
        DepreciationTaxRegime::TcjaPhaseDown => {
            statutory_bonus_depreciation_rate(in_service_date.year())
        }
        DepreciationTaxRegime::Obbba2025 => {
            if in_service_date > obbba_cutoff && effective_acq > obbba_cutoff {
                Decimal::new(100, 2)
            } else {
                statutory_bonus_depreciation_rate(in_service_date.year())
            }
        }
    }
}

/// Statutory IRC § 168(k) Bonus Depreciation rate when acquisition and placed-in-service dates coincide.
pub fn statutory_bonus_depreciation_rate_for_date(
    in_service_date: NaiveDate,
    regime: DepreciationTaxRegime,
) -> Decimal {
    statutory_bonus_depreciation_rate_for_dates(in_service_date, None, regime)
}

/// Statutory IRC § 179 `(max_deduction, phaseout_threshold)` limits by tax year (TCJA baseline).
pub fn statutory_section_179_limits(tax_year: i32) -> (Decimal, Decimal) {
    match tax_year {
        ..=2023 => (Decimal::from(1_160_000), Decimal::from(2_890_000)),
        2024 => (Decimal::from(1_220_000), Decimal::from(3_050_000)),
        2025 => (Decimal::from(1_250_000), Decimal::from(3_130_000)),
        _ => (Decimal::from(1_290_000), Decimal::from(3_220_000)),
    }
}

/// Statutory IRC § 179 `(max_deduction, phaseout_threshold)` limits under the selected [`DepreciationTaxRegime`].
pub fn statutory_section_179_limits_for_regime(
    tax_year: i32,
    regime: DepreciationTaxRegime,
) -> (Decimal, Decimal) {
    match regime {
        DepreciationTaxRegime::TcjaPhaseDown => statutory_section_179_limits(tax_year),
        DepreciationTaxRegime::Obbba2025 => match tax_year {
            2025 => (Decimal::from(2_500_000), Decimal::from(4_000_000)),
            // Rev. Proc. 2025-32 inflation-indexed OBBBA § 179 caps starting tax year 2026.
            y if y >= 2026 => (Decimal::from(2_560_000), Decimal::from(4_090_000)),
            _ => statutory_section_179_limits(tax_year),
        },
    }
}

/// Statutory Section 179 & Bonus Depreciation reference options displayed on Form 4562 schedules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatutoryDepreciationOptions {
    pub tax_year: i32,
    pub default_regime: DepreciationTaxRegime,
    #[serde(with = "rust_decimal::serde::str")]
    pub tcja_section_179_max: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tcja_section_179_phaseout: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tcja_bonus_rate: Decimal,
    pub tcja_label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub obbba_section_179_max: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub obbba_section_179_phaseout: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub obbba_bonus_rate: Decimal,
    pub obbba_label: String,
    pub farm_default_macrs_convention: String,
}

impl StatutoryDepreciationOptions {
    pub fn for_year(tax_year: i32) -> Self {
        let (tcja_179, tcja_po) =
            statutory_section_179_limits_for_regime(tax_year, DepreciationTaxRegime::TcjaPhaseDown);
        let tcja_bonus =
            statutory_bonus_depreciation_rate_for_regime(tax_year, DepreciationTaxRegime::TcjaPhaseDown);
        let (obbba_179, obbba_po) =
            statutory_section_179_limits_for_regime(tax_year, DepreciationTaxRegime::Obbba2025);
        let obbba_bonus =
            statutory_bonus_depreciation_rate_for_regime(tax_year, DepreciationTaxRegime::Obbba2025);
        Self {
            tax_year,
            default_regime: DepreciationTaxRegime::default_for_year(tax_year),
            tcja_section_179_max: tcja_179,
            tcja_section_179_phaseout: tcja_po,
            tcja_bonus_rate: tcja_bonus,
            tcja_label: format!(
                "TCJA Phase-Down ({tax_year}: ${tcja_179} §179 cap, {}% bonus)",
                (tcja_bonus * Decimal::from(100)).round()
            ),
            obbba_section_179_max: obbba_179,
            obbba_section_179_phaseout: obbba_po,
            obbba_bonus_rate: obbba_bonus,
            obbba_label: format!(
                "OBBBA 2025 ({tax_year}: ${obbba_179} §179 cap, {}% bonus)",
                (obbba_bonus * Decimal::from(100)).round()
            ),
            farm_default_macrs_convention: if tax_year >= 2018 {
                "200% DB MACRS for 3/5/7/10-yr farm machinery & equipment (post-TCJA IRC §168(b)(2)(B) / IRS Pub. 225); 150% DB for 15/20-yr farm property or by election"
                    .to_string()
            } else {
                "150% DB MACRS (pre-TCJA IRC §168(b)(2)(B) — IRS Pub. 946 Table A-14)".to_string()
            },
        }
    }
}

fn calendar_quarter(date: NaiveDate) -> usize {
    ((date.month() - 1) / 3) as usize // 0=Q1, 1=Q2, 2=Q3, 3=Q4
}

// ============================================================================
// 1. Fixed Asset & Livestock Basis Register (MACRS / Sec 179 / Form 4797)
// ============================================================================

/// Depreciation method supported by the fixed asset subledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepreciationMethod {
    StraightLine,
    #[serde(alias = "macrs_3_200db", alias = "macrs3_200db", alias = "macrs_3_200")]
    Macrs3,
    #[serde(alias = "macrs_5_200db", alias = "macrs5_200db", alias = "macrs_5_200")]
    Macrs5,
    #[serde(alias = "macrs_7_200db", alias = "macrs7_200db", alias = "macrs_7_200")]
    Macrs7,
    #[serde(alias = "macrs_10_200db", alias = "macrs10_200db", alias = "macrs_10_200")]
    Macrs10,
    Macrs15,
    Macrs20,
    /// 3-year 150% Declining Balance MACRS (IRC §168(b)(2)(B) farm property, IRS Pub. 946 Table A-14).
    #[serde(alias = "macrs_3_150db", alias = "macrs3_150db", alias = "macrs_3_150", alias = "macrs3_150")]
    Macrs3_150Db,
    /// 5-year 150% Declining Balance MACRS (IRC §168(b)(2)(B) farm machinery/livestock, Table A-14).
    #[serde(alias = "macrs_5_150db", alias = "macrs5_150db", alias = "macrs_5_150", alias = "macrs5_150")]
    Macrs5_150Db,
    /// 7-year 150% Declining Balance MACRS (IRC §168(b)(2)(B) farm equipment/grain bins, Table A-14).
    #[serde(alias = "macrs_7_150db", alias = "macrs7_150db", alias = "macrs_7_150", alias = "macrs7_150")]
    Macrs7_150Db,
    /// 10-year 150% Declining Balance MACRS (IRC §168(b)(2)(B) single-purpose ag structures, Table A-14).
    #[serde(alias = "macrs_10_150db", alias = "macrs10_150db", alias = "macrs_10_150", alias = "macrs10_150")]
    Macrs10_150Db,
    /// 10-year GDS Straight-Line MACRS (IRC §168(b)(3)(E) fruit- & nut-bearing trees and vines, Table A-8).
    #[serde(alias = "macrs_10_sl", alias = "macrs10_sl", alias = "fruit_tree_10_sl")]
    Macrs10Sl,
    /// 15-year 150% Declining Balance MACRS (drainage tile, fencing, land improvements, Table A-14).
    #[serde(alias = "macrs_15_150db", alias = "macrs15_150db", alias = "macrs_15_150", alias = "macrs15_150")]
    Macrs15_150Db,
    /// 20-year 150% Declining Balance MACRS (farm buildings & machine sheds, Table A-14).
    #[serde(alias = "macrs_20_150db", alias = "macrs20_150db", alias = "macrs_20_150", alias = "macrs20_150")]
    Macrs20_150Db,
    /// 27.5-year residential rental real property (IRS Pub. 946 Table A-6 Mid-Month Convention).
    #[serde(alias = "macrs_27_5", alias = "macrs27_5")]
    Macrs27_5MidMonth,
    /// 39-year nonresidential real property (IRS Pub. 946 Table A-7a Mid-Month Convention).
    #[serde(alias = "macrs_39", alias = "macrs39")]
    Macrs39MidMonth,
    Section179,
}

impl DepreciationMethod {
    pub fn macrs_table(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Macrs3 => Some(MACRS_3_HY),
            Self::Macrs5 => Some(MACRS_5_HY),
            Self::Macrs7 => Some(MACRS_7_HY),
            Self::Macrs10 => Some(MACRS_10_HY),
            Self::Macrs10Sl => Some(MACRS_10_SL_HY),
            Self::Macrs15 | Self::Macrs15_150Db => Some(MACRS_15_HY),
            Self::Macrs20 | Self::Macrs20_150Db => Some(MACRS_20_HY),
            Self::Macrs3_150Db => Some(MACRS_3_150DB_HY),
            Self::Macrs5_150Db => Some(MACRS_5_150DB_HY),
            Self::Macrs7_150Db => Some(MACRS_7_150DB_HY),
            Self::Macrs10_150Db => Some(MACRS_10_150DB_HY),
            Self::StraightLine
            | Self::Macrs27_5MidMonth
            | Self::Macrs39MidMonth
            | Self::Section179 => None,
        }
    }

    pub fn macrs_mid_quarter_table(self, quarter_idx: usize) -> Option<&'static [&'static str]> {
        let q = quarter_idx.min(3);
        match self {
            Self::Macrs3 => Some(MACRS_3_MQ[q]),
            Self::Macrs5 => Some(MACRS_5_MQ[q]),
            Self::Macrs7 => Some(MACRS_7_MQ[q]),
            Self::Macrs10 => Some(MACRS_10_MQ[q]),
            Self::Macrs10Sl => Some(MACRS_10_SL_MQ[q]),
            Self::Macrs15 | Self::Macrs15_150Db => Some(MACRS_15_MQ[q]),
            Self::Macrs20 | Self::Macrs20_150Db => Some(MACRS_20_MQ[q]),
            Self::Macrs3_150Db => Some(MACRS_3_150DB_MQ[q]),
            Self::Macrs5_150Db => Some(MACRS_5_150DB_MQ[q]),
            Self::Macrs7_150Db => Some(MACRS_7_150DB_MQ[q]),
            Self::Macrs10_150Db => Some(MACRS_10_150DB_MQ[q]),
            Self::StraightLine
            | Self::Macrs27_5MidMonth
            | Self::Macrs39MidMonth
            | Self::Section179 => None,
        }
    }

    pub fn is_mid_month_real_property(self) -> bool {
        matches!(self, Self::Macrs27_5MidMonth | Self::Macrs39MidMonth)
    }

    pub fn is_150_db(self) -> bool {
        matches!(
            self,
            Self::Macrs3_150Db
                | Self::Macrs5_150Db
                | Self::Macrs7_150Db
                | Self::Macrs10_150Db
                | Self::Macrs15
                | Self::Macrs15_150Db
                | Self::Macrs20
                | Self::Macrs20_150Db
        )
    }

    /// Converts any MACRS recovery class to its 150% Declining Balance equivalent (IRC §168(b)(2)(B)).
    pub fn to_150_db(self) -> Self {
        match self {
            Self::Macrs3 => Self::Macrs3_150Db,
            Self::Macrs5 => Self::Macrs5_150Db,
            Self::Macrs7 => Self::Macrs7_150Db,
            Self::Macrs10 => Self::Macrs10_150Db,
            Self::Macrs15 => Self::Macrs15_150Db,
            Self::Macrs20 => Self::Macrs20_150Db,
            other => other,
        }
    }

    /// Converts 3/5/7/10-year 150% DB methods to 200% DB GDS (15-yr and 20-yr remain 150% DB statutorily).
    pub fn to_200_db(self) -> Self {
        match self {
            Self::Macrs3_150Db => Self::Macrs3,
            Self::Macrs5_150Db => Self::Macrs5,
            Self::Macrs7_150Db => Self::Macrs7,
            Self::Macrs10_150Db => Self::Macrs10,
            other => other,
        }
    }

    /// Returns the IRS default MACRS method for a recovery class, tenant business profile,
    /// and placed-in-service tax year. Post-TCJA (`>= 2018`) `ag_farm` 3/5/7/10-year farm
    /// machinery and equipment default to 200% DB GDS under IRS Pub. 225, while 15- and
    /// 20-year farm property and pre-2018 farm property default to 150% DB.
    pub fn default_for_profile_in_year(
        profile: Option<BusinessProfile>,
        recovery_years: u32,
        placed_in_service_year: i32,
    ) -> Self {
        let base = match recovery_years {
            3 => Self::Macrs3,
            5 => Self::Macrs5,
            7 => Self::Macrs7,
            10 => Self::Macrs10,
            15 => Self::Macrs15,
            20 => Self::Macrs20,
            _ => Self::Macrs7,
        };
        if profile == Some(BusinessProfile::AgFarm) {
            if placed_in_service_year < 2018 || matches!(recovery_years, 15 | 20) {
                base.to_150_db()
            } else {
                base
            }
        } else {
            base
        }
    }

    /// Returns the current-law post-TCJA IRS default MACRS method for a recovery class and
    /// tenant business profile.
    pub fn default_for_profile(profile: Option<BusinessProfile>, recovery_years: u32) -> Self {
        Self::default_for_profile_in_year(profile, recovery_years, 2025)
    }

    pub fn is_bonus_eligible(self) -> bool {
        matches!(
            self,
            Self::Macrs3
                | Self::Macrs5
                | Self::Macrs7
                | Self::Macrs10
                | Self::Macrs10Sl
                | Self::Macrs15
                | Self::Macrs20
                | Self::Macrs3_150Db
                | Self::Macrs5_150Db
                | Self::Macrs7_150Db
                | Self::Macrs10_150Db
                | Self::Macrs15_150Db
                | Self::Macrs20_150Db
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StraightLine => "Straight-line",
            Self::Macrs3 => "3-year MACRS (200% declining balance)",
            Self::Macrs5 => "5-year MACRS (200% declining balance)",
            Self::Macrs7 => "7-year MACRS (200% declining balance)",
            Self::Macrs10 => "10-year MACRS (200% declining balance)",
            Self::Macrs10Sl => "10-year MACRS straight-line (fruit/nut trees & vines)",
            Self::Macrs3_150Db => "3-year MACRS (150% declining balance)",
            Self::Macrs5_150Db => "5-year MACRS (150% declining balance)",
            Self::Macrs7_150Db => "7-year MACRS (150% declining balance)",
            Self::Macrs10_150Db => "10-year MACRS (150% declining balance)",
            Self::Macrs15 | Self::Macrs15_150Db => "15-year MACRS (150% declining balance)",
            Self::Macrs20 | Self::Macrs20_150Db => "20-year MACRS (150% declining balance)",
            Self::Macrs27_5MidMonth => "27.5-year MACRS (mid-month)",
            Self::Macrs39MidMonth => "39-year MACRS (mid-month)",
            Self::Section179 => "Section 179",
        }
    }
}

/// Livestock tax classification distinguishing raised breeding ($0 basis, Form 4797 Sec 1231),
/// purchased breeding (5-yr MACRS, Sec 1245 recapture), and feeder resale (Schedule F Line 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivestockClass {
    #[default]
    None,
    /// Cash-basis raised breeding cattle/swine/horses: $0.00 tax basis, non-depreciable,
    /// 100% Form 4797 Part I Sec 1231 capital gain when held >= required holding period.
    RaisedBreeding,
    /// Purchased breeding bulls/cows/heifers: positive purchase basis, depreciable (MACRS 5-yr / Sec 179),
    /// subject to Form 4797 Part III Sec 1245 ordinary recapture on disposal.
    PurchasedBreeding,
    /// Feeder/market livestock bought for resale: non-depreciable; cost basis recovered on
    /// Schedule F Line 1b in the year of sale (ordinary farm income).
    FeederResale,
}

/// Request to register a fixed asset or livestock basis lot in the subledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterFixedAssetRequest {
    pub asset_id: String,
    pub name: String,
    #[serde(default = "default_asset_category")]
    pub category: String,
    pub in_service_date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub cost_basis: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    /// Useful life in months (used by `StraightLine`; defaults to 60 months).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_life_months: Option<u32>,
    /// Optional partial Section 179 immediate expensing election taken in the in-service year
    /// before MACRS is applied to the remaining depreciable basis.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub section_179_election: Option<Decimal>,
    #[serde(default)]
    pub livestock_class: LivestockClass,
    #[serde(default = "default_fixed_asset_acct")]
    pub asset_account: String,
    /// Optional funding account (e.g. `1100` Bank or `2500` Loans Payable). When provided and
    /// `cost_basis > 0`, posts balanced `Dr 1500 Fixed Assets / Cr funding_account`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_or_vin: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 fixed asset registration supporting opt-in IRC § 168(k) Bonus Depreciation,
/// real-property classification (blocks § 179 / Mid-Quarter), and livestock herd head counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterFixedAssetV2Request {
    pub asset_id: String,
    pub name: String,
    #[serde(default = "default_asset_category")]
    pub category: String,
    pub in_service_date: NaiveDate,
    /// Optional acquisition date for IRC § 168(k) / OBBBA bonus depreciation cutoff rules
    /// (defaults to `in_service_date` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquisition_date: Option<NaiveDate>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub cost_basis: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_life_months: Option<u32>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub section_179_election: Option<Decimal>,
    /// Opt-in IRC § 168(k) Special (Bonus) Depreciation election (defaults to `false`).
    #[serde(default)]
    pub bonus_depreciation_elected: bool,
    /// Optional explicit bonus rate override in `[0.00, 1.00]` (defaults to statutory § 168(k) phase-down).
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub bonus_depreciation_rate_override: Option<Decimal>,
    /// True for land improvements/buildings not eligible for § 179 or Mid-Quarter personal-property test.
    #[serde(default)]
    pub is_real_property: bool,
    /// Optional head count for livestock herds enabling pro-rata partial culling on disposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_count: Option<u32>,
    #[serde(default)]
    pub livestock_class: LivestockClass,
    #[serde(default = "default_fixed_asset_acct")]
    pub asset_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_or_vin: Option<String>,
    /// Optional explicit MACRS declining balance selector (`150` for IRC §168(b)(2)(B) farm property
    /// or `200` for standard GDS). When omitted, uses `method` as provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declining_balance_pct: Option<u16>,
    /// Optional statutory depreciation tax regime (`tcja_phase_down` or `obbba_2025`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_regime: Option<DepreciationTaxRegime>,
    /// Prior accumulated depreciation already taken before migrating this asset into Bomcad.
    /// Required when running depreciation in a recovery year after `in_service_date.year()` without
    /// prior Bomcad depreciation runs.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub opening_accumulated_depreciation: Option<Decimal>,
    /// Optional last tax year covered by `opening_accumulated_depreciation` (defaults to covering
    /// all prior years before the first Bomcad run when `opening_accumulated_depreciation` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_depreciated_through_year: Option<i32>,
    /// Optional prior-system disallowed IRC § 179 carryforward imported alongside opening basis.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub opening_section_179_carryforward: Option<Decimal>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RegisterFixedAssetRequest> for RegisterFixedAssetV2Request {
    fn from(r: RegisterFixedAssetRequest) -> Self {
        Self {
            asset_id: r.asset_id,
            name: r.name,
            category: r.category,
            in_service_date: r.in_service_date,
            acquisition_date: None,
            cost_basis: r.cost_basis,
            salvage_value: r.salvage_value,
            method: r.method,
            useful_life_months: r.useful_life_months,
            section_179_election: r.section_179_election,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: r.method.is_mid_month_real_property(),
            head_count: None,
            livestock_class: r.livestock_class,
            asset_account: r.asset_account,
            funding_account: r.funding_account,
            enterprise_tag: r.enterprise_tag,
            serial_or_vin: r.serial_or_vin,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: r.notes,
            sign_off: r.sign_off,
        }
    }
}

fn default_asset_category() -> String {
    "equipment".to_string()
}

fn default_fixed_asset_acct() -> String {
    accounts::FIXED_ASSETS.to_string()
}

/// Fixed asset or livestock register record with live accumulated depreciation & disposal state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAsset {
    pub asset_id: String,
    pub name: String,
    pub category: String,
    pub in_service_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquisition_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    pub useful_life_months: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub section_179_election: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub section_179_carryforward: Decimal,
    #[serde(default)]
    pub bonus_depreciation_elected: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub bonus_depreciation_rate_override: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_regime: Option<DepreciationTaxRegime>,
    #[serde(default)]
    pub is_real_property: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_head_count: Option<u32>,
    pub livestock_class: LivestockClass,
    pub asset_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_or_vin: Option<String>,
    pub notes: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub accumulated_depreciation: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub opening_accumulated_depreciation: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_depreciated_through_year: Option<i32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_book_value: Decimal,
    #[serde(default)]
    pub depreciated_tax_years: Vec<i32>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquisition_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposal: Option<AssetDisposalRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial_disposals: Vec<AssetDisposalRecord>,
}

/// Request to compute and post an annual depreciation run (`Dr Depreciation / Cr Accum Depr`) with `DimensionTags`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostDepreciationRunRequest {
    pub run_id: String,
    pub tax_year: i32,
    pub posting_date: NaiveDate,
    /// Optional subset of `asset_id`s; empty runs all eligible active depreciable assets.
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 depreciation run request supporting optional taxable business income cap for IRC § 179(b)(3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostDepreciationRunV2Request {
    pub run_id: String,
    pub tax_year: i32,
    pub posting_date: NaiveDate,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    /// Optional taxable business income ceiling for IRC § 179(b)(3); excess carries forward.
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub business_income_limit: Option<Decimal>,
    /// Optional statutory depreciation tax regime (`tcja_phase_down` or `obbba_2025`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_regime: Option<DepreciationTaxRegime>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<PostDepreciationRunRequest> for PostDepreciationRunV2Request {
    fn from(r: PostDepreciationRunRequest) -> Self {
        Self {
            run_id: r.run_id,
            tax_year: r.tax_year,
            posting_date: r.posting_date,
            asset_ids: r.asset_ids,
            business_income_limit: None,
            tax_regime: None,
            sign_off: r.sign_off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationLineSummary {
    pub asset_id: String,
    pub asset_name: String,
    pub method: DepreciationMethod,
    pub recovery_year: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub section_179_amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub bonus_depreciation_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub regular_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_depreciation: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub section_179_carryforward: Decimal,
    #[serde(default = "default_convention_hy")]
    pub convention: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_adjusted_basis: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
}

fn default_convention_hy() -> String {
    "HY".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationRunResult {
    pub run_id: String,
    pub tax_year: i32,
    pub posting_date: NaiveDate,
    pub idempotent_replay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_depreciation: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_bonus_depreciation: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub section_179_carryforward: Decimal,
    #[serde(default)]
    pub mid_quarter_triggered: bool,
    pub lines: Vec<DepreciationLineSummary>,
}

/// Request to dispose (sell or trade in) a fixed asset or livestock lot and compute Form 4797.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisposeFixedAssetRequest {
    pub disposal_id: String,
    pub asset_id: String,
    pub disposal_date: NaiveDate,
    /// Sale proceeds or fair-market trade-in allowance (post-TCJA personal property trade-ins
    /// are taxable Form 4797 dispositions).
    #[serde(deserialize_with = "de_decimal_flex")]
    pub sale_proceeds: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub disposal_costs: Decimal,
    /// Account debited for net proceeds (defaults to `1100` Checking; can be `1500` for trade-in).
    #[serde(default = "default_checking_acct")]
    pub proceeds_account: String,
    #[serde(default = "default_true_flag")]
    pub post_to_ledger: bool,
    /// True for breeding cattle & horses (24-month IRC § 1231(b)(3)(A) holding period vs 12-month
    /// for swine/sheep/machinery).
    #[serde(default = "default_true_flag")]
    pub is_cattle_or_horse: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 disposal request supporting partial livestock herd culling (`culled_head_count`)
/// and safe opt-in disposal-year depreciation (`auto_post_disposal_year_depreciation`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisposeFixedAssetV2Request {
    pub disposal_id: String,
    pub asset_id: String,
    pub disposal_date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub sale_proceeds: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub disposal_costs: Decimal,
    #[serde(default = "default_checking_acct")]
    pub proceeds_account: String,
    #[serde(default = "default_true_flag")]
    pub post_to_ledger: bool,
    #[serde(default = "default_true_flag")]
    pub is_cattle_or_horse: bool,
    /// Optional number of head culled from a multi-head livestock lot (computes pro-rata basis).
    #[serde(default, alias = "head_count_disposed", skip_serializing_if = "Option::is_none")]
    pub culled_head_count: Option<u32>,
    /// When `true` and depreciation has not yet been posted for `disposal_date.year()`,
    /// automatically posts disposal-year MACRS/SL depreciation before computing Form 4797 basis.
    #[serde(default)]
    pub auto_post_disposal_year_depreciation: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<DisposeFixedAssetRequest> for DisposeFixedAssetV2Request {
    fn from(r: DisposeFixedAssetRequest) -> Self {
        Self {
            disposal_id: r.disposal_id,
            asset_id: r.asset_id,
            disposal_date: r.disposal_date,
            sale_proceeds: r.sale_proceeds,
            disposal_costs: r.disposal_costs,
            proceeds_account: r.proceeds_account,
            post_to_ledger: r.post_to_ledger,
            is_cattle_or_horse: r.is_cattle_or_horse,
            culled_head_count: None,
            auto_post_disposal_year_depreciation: false,
            notes: r.notes,
            sign_off: r.sign_off,
        }
    }
}

fn default_checking_acct() -> String {
    small_biz_accounts::CHECKING.to_string()
}

fn default_true_flag() -> bool {
    true
}

/// Form 4797 (or Schedule F Line 1 for feeder livestock) disposition record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetDisposalRecord {
    pub disposal_id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub livestock_class: LivestockClass,
    pub in_service_date: NaiveDate,
    pub disposal_date: NaiveDate,
    pub holding_months: i32,
    pub is_long_term_1231: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub adjusted_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub sale_proceeds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub disposal_costs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_proceeds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gain_loss: Decimal,
    /// Form 4797 Part III IRC § 1245 ordinary depreciation recapture (`min(gain, accum_depr)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub section_1245_recapture: Decimal,
    /// Form 4797 Part I IRC § 1231 capital gain (if > 0) or § 1231 ordinary loss (if < 0).
    #[serde(with = "rust_decimal::serde::str")]
    pub section_1231_gain_loss: Decimal,
    /// Ordinary gain/loss (Sec 1245 recapture + short-term Part II + Schedule F feeder resale).
    #[serde(with = "rust_decimal::serde::str")]
    pub ordinary_gain_loss: Decimal,
    pub form_4797_part: String,
    pub form_classification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub culled_head_count: Option<u32>,
    #[serde(default)]
    pub is_partial_disposal: bool,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub disposal_year_depreciation_posted: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAssetScheduleRow {
    pub asset_id: String,
    pub name: String,
    pub category: String,
    pub in_service_date: NaiveDate,
    pub method: DepreciationMethod,
    pub livestock_class: LivestockClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub salvage_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_year_depreciation: Decimal,
    pub current_year_posted: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub adjusted_tax_basis: Decimal,
    pub status: String,
}

/// Complete annual Fixed Asset, Form 4562 Depreciation, and Form 4797 Disposition schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAssetSchedule {
    pub tax_year: i32,
    pub rows: Vec<FixedAssetScheduleRow>,
    pub form_4797_disposals: Vec<AssetDisposalRecord>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_current_year_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_accumulated_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_book_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_section_1245_recapture: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_section_1231_gain_loss: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ordinary_gain_loss: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statutory_options: Option<StatutoryDepreciationOptions>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FixedAssetRegisteredPayload {
    asset_id: String,
    name: String,
    category: String,
    in_service_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acquisition_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    salvage_value: Decimal,
    method: DepreciationMethod,
    useful_life_months: u32,
    #[serde(with = "rust_decimal::serde::str")]
    section_179_election: Decimal,
    #[serde(default)]
    bonus_depreciation_elected: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    bonus_depreciation_rate_override: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tax_regime: Option<DepreciationTaxRegime>,
    #[serde(default)]
    is_real_property: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_count: Option<u32>,
    livestock_class: LivestockClass,
    asset_account: AccountCode,
    enterprise_tag: Option<String>,
    serial_or_vin: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    opening_accumulated_depreciation: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opening_depreciated_through_year: Option<i32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    opening_section_179_carryforward: Option<Decimal>,
    notes: String,
    acquisition_journal_id: Option<String>,
}

fn ensure_role_account(
    ws: &BooksWorkspace,
    sign_off: &ActionSignOff,
    role: AccountRole,
    fallback_code: &str,
    fallback_name: &str,
    fallback_type: AccountType,
    fallback_hint: Option<&str>,
) -> ErpResult<AccountCode> {
    let resolved = resolve_account_by_role(ws, role, fallback_code)?;
    let catalog = load_accounts_catalog(ws)?;
    if !catalog.contains_key(&resolved) {
        ensure_system_books_account(
            ws,
            sign_off,
            resolved.as_str(),
            fallback_name,
            fallback_type,
            role,
            fallback_hint,
        )?;
    }
    Ok(resolved)
}

fn sync_fixed_asset_to_master(ws: &BooksWorkspace, asset: &FixedAsset) {
    let depr_acct = resolve_account_by_role(
        ws,
        AccountRole::Depreciation,
        accounts::DEPRECIATION_EXPENSE,
    )
    .unwrap_or_else(|_| AccountCode::from(accounts::DEPRECIATION_EXPENSE));
    let accum_acct = resolve_account_by_role(
        ws,
        AccountRole::ContraAsset,
        accounts::ACCUMULATED_DEPRECIATION,
    )
    .unwrap_or_else(|_| AccountCode::from(accounts::ACCUMULATED_DEPRECIATION));
    let master_method = match asset.method {
        DepreciationMethod::StraightLine
        | DepreciationMethod::Macrs27_5MidMonth
        | DepreciationMethod::Macrs39MidMonth => MasterDepreciationMethod::StraightLine,
        DepreciationMethod::Macrs3
        | DepreciationMethod::Macrs5
        | DepreciationMethod::Macrs3_150Db
        | DepreciationMethod::Macrs5_150Db => MasterDepreciationMethod::Macrs5,
        DepreciationMethod::Macrs7 | DepreciationMethod::Macrs7_150Db => {
            MasterDepreciationMethod::Macrs7
        }
        DepreciationMethod::Macrs10
        | DepreciationMethod::Macrs10_150Db
        | DepreciationMethod::Macrs10Sl => {
            MasterDepreciationMethod::Macrs10
        }
        DepreciationMethod::Macrs15 | DepreciationMethod::Macrs15_150Db => {
            MasterDepreciationMethod::Macrs15
        }
        DepreciationMethod::Macrs20 | DepreciationMethod::Macrs20_150Db => {
            MasterDepreciationMethod::Macrs20
        }
        DepreciationMethod::Section179 => MasterDepreciationMethod::Section179,
    };
    let master_livestock = match asset.livestock_class {
        LivestockClass::None => MasterLivestockClass::None,
        LivestockClass::RaisedBreeding => MasterLivestockClass::RaisedBreeding,
        LivestockClass::PurchasedBreeding => MasterLivestockClass::PurchasedBreeding,
        LivestockClass::FeederResale => MasterLivestockClass::FeederResale,
    };
    let status = if asset.status == "disposed" {
        MasterFixedAssetStatus::Disposed
    } else if asset.net_book_value <= Decimal::ZERO && asset.cost_basis > Decimal::ZERO {
        MasterFixedAssetStatus::FullyDepreciated
    } else {
        MasterFixedAssetStatus::InService
    };
    let rec = MasterFixedAssetRecord {
        id: asset.asset_id.clone(),
        company: ws.company().clone(),
        asset_tag: asset.asset_id.clone(),
        name: asset.name.clone(),
        category: asset.category.clone(),
        serial_no: asset
            .serial_or_vin
            .as_ref()
            .map(|s| bomcad_erp_core::SerialNo::new(s.clone())),
        in_service_date: asset.in_service_date,
        cost_basis: asset.cost_basis,
        salvage_value: asset.salvage_value,
        accumulated_depreciation: asset.accumulated_depreciation,
        asset_account: asset.asset_account.clone(),
        accum_depr_account: accum_acct,
        depr_expense_account: depr_acct,
        depreciation_method: master_method,
        livestock_class: master_livestock,
        enterprise_tag: asset.enterprise_tag.clone(),
        disposed_date: asset.disposal.as_ref().map(|d| d.disposal_date),
        disposal_proceeds: asset.disposal.as_ref().map(|d| d.sale_proceeds),
        status,
    };
    let _ = ws.store().with_writer_tx(|tx| {
        match MasterStore::get::<MasterFixedAssetRecord>(tx, &rec.id)? {
            Some(existing) => {
                let _ = MasterStore::update(tx, &rec, existing.version)?;
            }
            None => {
                let _ = MasterStore::create(tx, &rec)?;
            }
        }
        Ok(())
    });
}


#[cfg(test)]
mod tests {
    mod assets_tests;
    mod loans_1099_tests;
    use std::str::FromStr;
    use tempfile::TempDir;

    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::purchasing::{
        PayBillRequest, RecordBillRequest, pay_vendor_bill, record_vendor_bill,
    };
    use crate::workspace::{CompanyDetails, testing};

    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("derek")
    }

    fn farm_books() -> (TempDir, BooksWorkspace) {
        let tmp = TempDir::new().unwrap();
        let ws = testing::books(
            tmp.path().join("assets-loans"),
            CompanyDetails {
                company_code: "VOSS01".into(),
                legal_name: "Voss Grain & Cattle LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                tax_id: Some("47-8877665".into()),
                street: None,
                city: Some("Wahoo".into()),
                state: Some("NE".into()),
                postal_code: Some("68066".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2024, 1, 1),
                memo: "Opening balance".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("500000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("500000.00"),
                        side: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        (tmp, ws)
    }

}

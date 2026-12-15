//! Fixed assets, depreciation (MACRS/Sec 179/Straight-Line), Form 4797 dispositions,
//! loan & operating LOC amortization, and IRS 1099-NEC / 1099-MISC (Box 1 Rent) tracking.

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
use crate::vault::BooksWorkspace;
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

/// Statutory IRC § 168(k) Bonus Depreciation rate for an asset placed in service on `in_service_date`.
/// Under OBBBA (2025), 100% bonus depreciation applies to property acquired and placed in service
/// after January 19, 2025 (`>= 2025-01-20`); property on or before `2025-01-19` uses the TCJA
/// phase-down schedule.
pub fn statutory_bonus_depreciation_rate_for_date(
    in_service_date: NaiveDate,
    regime: DepreciationTaxRegime,
) -> Decimal {
    let obbba_cutoff = NaiveDate::from_ymd_opt(2025, 1, 19).expect("valid OBBBA cutoff date");
    match regime {
        DepreciationTaxRegime::TcjaPhaseDown => {
            statutory_bonus_depreciation_rate(in_service_date.year())
        }
        DepreciationTaxRegime::Obbba2025 => {
            if in_service_date > obbba_cutoff {
                Decimal::new(100, 2)
            } else {
                statutory_bonus_depreciation_rate(in_service_date.year())
            }
        }
    }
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
    #[serde(deserialize_with = "de_decimal_flex")]
    pub cost_basis: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub salvage_value: Decimal,
    pub method: DepreciationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_life_months: Option<u32>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub section_179_election: Option<Decimal>,
    /// Opt-in IRC § 168(k) Special (Bonus) Depreciation election (defaults `false` on legacy).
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
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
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
        DepreciationMethod::Macrs10 | DepreciationMethod::Macrs10_150Db => {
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
    let _ = tenant_db.with_writer_tx(|tx| {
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

/// Registers a fixed asset or livestock basis record (idempotent by `asset_id`).
pub fn register_fixed_asset(
    ws: &BooksWorkspace,
    req: impl Into<RegisterFixedAssetV2Request>,
) -> ErpResult<FixedAsset> {
    register_fixed_asset_v2(ws, req.into())
}

/// Concrete-typed v2 entry point supporting IRC § 168(k) Bonus Depreciation, real property,
/// and livestock herd head counts.
pub fn register_fixed_asset_v2(
    ws: &BooksWorkspace,
    req: RegisterFixedAssetV2Request,
) -> ErpResult<FixedAsset> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.register")?;
    let aid = req.asset_id.trim();
    if aid.is_empty() {
        return Err(ErpError::Validation("asset_id must not be empty".into()));
    }
    if req.name.trim().is_empty() {
        return Err(ErpError::Validation("asset name must not be empty".into()));
    }

    if let Some(existing) = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == aid)
    {
        return Ok(existing);
    }

    let ccy = ws.currency();
    let cost_basis = norm_ccy(req.cost_basis, ccy);
    let salvage_value = norm_ccy(req.salvage_value, ccy);
    if cost_basis < Decimal::ZERO || salvage_value < Decimal::ZERO {
        return Err(ErpError::Validation(
            "cost_basis and salvage_value cannot be negative".into(),
        ));
    }
    if salvage_value > cost_basis {
        return Err(ErpError::Validation(
            "salvage_value cannot exceed cost_basis".into(),
        ));
    }

    let resolved_method = match req.declining_balance_pct {
        Some(150) => req.method.to_150_db(),
        Some(200) => req.method.to_200_db(),
        Some(other) => {
            return Err(ErpError::Validation(format!(
                "declining_balance_pct must be 150 or 200 (got {other})"
            )));
        }
        None => {
            if ws.business_profile() == Some(BusinessProfile::AgFarm)
                && (req.in_service_date.year() < 2018
                    || matches!(
                        req.method,
                        DepreciationMethod::Macrs15 | DepreciationMethod::Macrs20
                    ))
            {
                req.method.to_150_db()
            } else {
                req.method
            }
        }
    };

    if let Some(hc) = req.head_count
        && hc == 0
    {
        return Err(ErpError::Validation(
            "head_count must be positive when provided".into(),
        ));
    }

    match req.livestock_class {
        LivestockClass::RaisedBreeding => {
            if cost_basis != Decimal::ZERO {
                return Err(ErpError::Validation(
                    "RaisedBreeding livestock has $0.00 tax cost basis on cash-basis farms; use PurchasedBreeding for purchased animals with positive basis".into(),
                ));
            }
        }
        LivestockClass::None | LivestockClass::PurchasedBreeding | LivestockClass::FeederResale => {
            if cost_basis <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "cost_basis must be positive for non-raised fixed assets and purchased livestock".into(),
                ));
            }
        }
    }

    let is_real_property = req.is_real_property || resolved_method.is_mid_month_real_property();
    let sec179 = match req.section_179_election {
        Some(v) => {
            let r = norm_ccy(v, ccy);
            if r < Decimal::ZERO || r > cost_basis {
                return Err(ErpError::Validation(format!(
                    "section_179_election ({r}) must be within 0..={cost_basis}"
                )));
            }
            if is_real_property && r > Decimal::ZERO {
                return Err(ErpError::Validation(
                    "Section 179 immediate expensing is not permitted on 27.5-yr / 39-yr real property".into(),
                ));
            }
            if matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) && r > Decimal::ZERO
            {
                return Err(ErpError::Validation(
                    "Section 179 is not permitted on RaisedBreeding or FeederResale livestock".into(),
                ));
            }
            r
        }
        None if resolved_method == DepreciationMethod::Section179
            && !is_real_property
            && !matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) =>
        {
            cost_basis
        }
        None => Decimal::ZERO,
    };

    if let Some(rate) = req.bonus_depreciation_rate_override
        && (rate < Decimal::ZERO || rate > Decimal::ONE)
    {
        return Err(ErpError::Validation(format!(
            "bonus_depreciation_rate_override ({rate}) must be within 0..=1"
        )));
    }

    let useful_life_months = req.useful_life_months.unwrap_or(match resolved_method {
        DepreciationMethod::StraightLine => 60,
        DepreciationMethod::Macrs3 | DepreciationMethod::Macrs3_150Db => 36,
        DepreciationMethod::Macrs5 | DepreciationMethod::Macrs5_150Db => 60,
        DepreciationMethod::Macrs7 | DepreciationMethod::Macrs7_150Db => 84,
        DepreciationMethod::Macrs10 | DepreciationMethod::Macrs10_150Db => 120,
        DepreciationMethod::Macrs15 | DepreciationMethod::Macrs15_150Db => 180,
        DepreciationMethod::Macrs20 | DepreciationMethod::Macrs20_150Db => 240,
        DepreciationMethod::Macrs27_5MidMonth => 330,
        DepreciationMethod::Macrs39MidMonth => 468,
        DepreciationMethod::Section179 => 12,
    });
    if useful_life_months == 0 {
        return Err(ErpError::Validation(
            "useful_life_months must be positive".into(),
        ));
    }

    let resolved_asset_code = if req.asset_account.trim() == accounts::FIXED_ASSETS {
        ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::FixedAsset,
            accounts::FIXED_ASSETS,
            "Property, Plant & Equipment",
            AccountType::Asset,
            Some("Form 4562 Fixed Assets"),
        )?
    } else {
        AccountCode::from(req.asset_account.trim())
    };
    let catalog = load_accounts_catalog(ws)?;
    let asset_acct = require_active_account(&catalog, resolved_asset_code.as_str())?;

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut acq_je_id = None;
    if let Some(ref fund_code) = req
        .funding_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && cost_basis > Decimal::ZERO
    {
        let fund_acct = require_active_account(&catalog, fund_code)?;
        let je_id = format!("FA-ACQ-{aid}");
        let mut dims = DimensionTags::new()
            .with_tax_line_hint("Form 4562 Fixed Asset Acquisition")
            .with_custom("asset_id", aid)
            .with_custom("cash_flow_activity", "investing");
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Capitalize fixed asset {} ({})", aid, req.name.trim());
        let entry = JournalEntry {
            id: je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.in_service_date,
            document_date: req.in_service_date,
            period: FiscalPeriod::from_date(req.in_service_date),
            reference: format!("FA-ACQ:{aid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(asset_acct.code.clone(), cost_basis, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(fund_acct.code, cost_basis, ccy, memo),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        acq_je_id = Some(posted.entry.id);
    }

    let payload = FixedAssetRegisteredPayload {
        asset_id: aid.to_string(),
        name: req.name.trim().to_string(),
        category: req.category.trim().to_string(),
        in_service_date: req.in_service_date,
        cost_basis,
        salvage_value,
        method: resolved_method,
        useful_life_months,
        section_179_election: sec179,
        bonus_depreciation_elected: req.bonus_depreciation_elected,
        bonus_depreciation_rate_override: req.bonus_depreciation_rate_override,
        tax_regime: req.tax_regime,
        is_real_property,
        head_count: req.head_count,
        livestock_class: req.livestock_class,
        asset_account: asset_acct.code.clone(),
        enterprise_tag: ent_tag.clone(),
        serial_or_vin: req
            .serial_or_vin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        notes: req.notes.trim().to_string(),
        acquisition_journal_id: acq_je_id.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        aid,
        "books.fixed_asset_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.in_service_date));
    ws.store().append(&[ev])?;

    let asset = FixedAsset {
        asset_id: payload.asset_id,
        name: payload.name,
        category: payload.category,
        in_service_date: payload.in_service_date,
        cost_basis: payload.cost_basis,
        salvage_value: payload.salvage_value,
        method: payload.method,
        useful_life_months: payload.useful_life_months,
        section_179_election: payload.section_179_election,
        section_179_carryforward: Decimal::ZERO,
        bonus_depreciation_elected: payload.bonus_depreciation_elected,
        bonus_depreciation_rate_override: payload.bonus_depreciation_rate_override,
        tax_regime: payload.tax_regime,
        is_real_property: payload.is_real_property,
        head_count: payload.head_count,
        remaining_head_count: payload.head_count,
        livestock_class: payload.livestock_class,
        asset_account: payload.asset_account,
        enterprise_tag: payload.enterprise_tag,
        serial_or_vin: payload.serial_or_vin,
        notes: payload.notes,
        accumulated_depreciation: Decimal::ZERO,
        net_book_value: payload.cost_basis,
        depreciated_tax_years: vec![],
        status: "active".to_string(),
        acquisition_journal_id: payload.acquisition_journal_id,
        disposal: None,
        partial_disposals: vec![],
    };
    sync_fixed_asset_to_master(ws, &asset);
    Ok(asset)
}

struct PriorDeprLine {
    section_179_amount: Decimal,
    section_179_carryforward: Decimal,
    run_cost_basis: Decimal,
}

fn original_cost_basis(asset: &FixedAsset) -> Decimal {
    let partial_cost: Decimal = asset.partial_disposals.iter().map(|p| p.cost_basis).sum();
    asset.cost_basis + partial_cost
}

fn cost_basis_as_of_year(asset: &FixedAsset, tax_year: i32) -> Decimal {
    let original = original_cost_basis(asset);
    let disposed_through_year: Decimal = asset
        .partial_disposals
        .iter()
        .filter(|p| p.disposal_date.year() <= tax_year)
        .map(|p| p.cost_basis)
        .sum();
    (original - disposed_through_year).max(Decimal::ZERO)
}

fn scale_basis_pro_rata(
    amount: Decimal,
    remaining_cost_basis: Decimal,
    original_cost_basis: Decimal,
    currency: Currency,
) -> Decimal {
    if amount <= Decimal::ZERO || remaining_cost_basis <= Decimal::ZERO {
        return Decimal::new(0, currency.minor_units());
    }
    let scaled =
        if original_cost_basis > Decimal::ZERO && remaining_cost_basis < original_cost_basis {
            norm_ccy(amount * remaining_cost_basis / original_cost_basis, currency)
        } else {
            norm_ccy(amount, currency)
        };
    scaled.clamp(Decimal::ZERO, norm_ccy(remaining_cost_basis, currency))
}

fn scaled_prior_sec179_state(
    lines: &[PriorDeprLine],
    target_cost_basis: Decimal,
    original_cost_basis: Decimal,
    currency: Currency,
) -> (Decimal, Decimal) {
    let mut scaled_ded = Decimal::ZERO;
    let mut scaled_cf = Decimal::ZERO;
    for line in lines {
        let base_cost = if line.run_cost_basis > Decimal::ZERO {
            line.run_cost_basis
        } else {
            original_cost_basis
        };
        scaled_ded += scale_basis_pro_rata(
            line.section_179_amount,
            target_cost_basis,
            base_cost,
            currency,
        );
        scaled_cf = scale_basis_pro_rata(
            line.section_179_carryforward,
            target_cost_basis,
            base_cost,
            currency,
        );
    }
    let elected = norm_ccy(scaled_ded + scaled_cf, currency)
        .clamp(Decimal::ZERO, norm_ccy(target_cost_basis, currency));
    (elected, norm_ccy(scaled_cf, currency))
}

/// Evaluates the IRC § 168(d)(3) Mid-Quarter Convention test for `placed_in_service_year`:
/// returns `true` when strictly more than 40% of aggregate depreciable basis (after § 179) of
/// personal property placed in service during `placed_in_service_year` was placed in service in Q4.
pub fn is_mid_quarter_convention_triggered(assets: &[FixedAsset], placed_in_service_year: i32) -> bool {
    let mut total_basis = Decimal::ZERO;
    let mut q4_basis = Decimal::ZERO;
    for a in assets {
        if a.in_service_date.year() != placed_in_service_year {
            continue;
        }
        if a.is_real_property
            || a.method.is_mid_month_real_property()
            || a.method == DepreciationMethod::StraightLine
            || matches!(
                a.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            )
        {
            continue;
        }
        // Property placed in service and disposed of in the exact same year is excluded from § 168(d)(3).
        if a.disposal
            .as_ref()
            .is_some_and(|d| d.disposal_date.year() == placed_in_service_year)
        {
            continue;
        }
        let original_cost = original_cost_basis(a);
        let year_cost = cost_basis_as_of_year(a, placed_in_service_year);
        let year_sec179 =
            scale_basis_pro_rata(a.section_179_election, year_cost, original_cost, Currency::USD);
        let basis_after_179 = (year_cost - year_sec179).max(Decimal::ZERO);
        if basis_after_179 <= Decimal::ZERO {
            continue;
        }
        total_basis += basis_after_179;
        if calendar_quarter(a.in_service_date) == 3 {
            q4_basis += basis_after_179;
        }
    }
    total_basis > Decimal::ZERO && q4_basis * Decimal::from(100) > total_basis * Decimal::from(40)
}

/// Detailed statutory depreciation breakdown for one asset in `tax_year`:
/// `(sec179_allowed, bonus_depr, regular_depr, recovery_year, convention_code)`.
pub fn compute_asset_year_depreciation_detailed(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_date: Option<NaiveDate>,
    use_mid_quarter: bool,
    sec179_allowed_override: Option<Decimal>,
    currency: Currency,
) -> (Decimal, Decimal, Decimal, u32, &'static str) {
    compute_asset_year_depreciation_with_carryforward(
        asset,
        tax_year,
        prior_accumulated,
        disposal_date,
        use_mid_quarter,
        sec179_allowed_override,
        None,
        Decimal::ZERO,
        None,
        currency,
    )
}

#[allow(clippy::too_many_arguments)]
fn compute_asset_year_depreciation_with_carryforward(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_date: Option<NaiveDate>,
    use_mid_quarter: bool,
    sec179_allowed_override: Option<Decimal>,
    sec179_elected_basis_reduction: Option<Decimal>,
    sec179_reserved_carryforward: Decimal,
    run_tax_regime: Option<DepreciationTaxRegime>,
    currency: Currency,
) -> (Decimal, Decimal, Decimal, u32, &'static str) {
    if matches!(
        asset.livestock_class,
        LivestockClass::RaisedBreeding | LivestockClass::FeederResale
    ) {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
    }
    if tax_year < asset.in_service_date.year() {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
    }
    let disposal_year = disposal_date.map(|d| d.year());
    if let Some(dy) = disposal_year {
        if tax_year > dy {
            return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
        }
        // Treas. Reg. § 1.168(d)-1(b)(3)(ii): no MACRS personal-property depreciation if placed in
        // service and disposed in the exact same tax year.
        if dy == asset.in_service_date.year()
            && !matches!(
                asset.method,
                DepreciationMethod::StraightLine
                    | DepreciationMethod::Macrs27_5MidMonth
                    | DepreciationMethod::Macrs39MidMonth
            )
        {
            return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 1, "HY");
        }
    }

    let recovery_year = (tax_year - asset.in_service_date.year() + 1) as u32;
    let depreciable_cap = match asset.method {
        DepreciationMethod::StraightLine => {
            (asset.cost_basis - asset.salvage_value - prior_accumulated).max(Decimal::ZERO)
        }
        _ => (asset.cost_basis - prior_accumulated).max(Decimal::ZERO),
    };
    if depreciable_cap <= Decimal::ZERO {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, recovery_year, "HY");
    }

    match asset.method {
        DepreciationMethod::Section179 => {
            let desired = if recovery_year == 1 {
                sec179_allowed_override.unwrap_or(asset.cost_basis)
            } else {
                sec179_allowed_override.unwrap_or(Decimal::ZERO)
            };
            let sec179 = desired.min(depreciable_cap);
            (
                norm_ccy(sec179, currency),
                Decimal::ZERO,
                Decimal::ZERO,
                recovery_year,
                "S179",
            )
        }
        DepreciationMethod::StraightLine => {
            let total_depreciable = (asset.cost_basis - asset.salvage_value).max(Decimal::ZERO);
            let life_months = Decimal::from(asset.useful_life_months.max(1));
            let active_months: u32 = if tax_year == asset.in_service_date.year() {
                let end_month = if disposal_year == Some(tax_year) {
                    disposal_date.map(|d| d.month()).unwrap_or(12)
                } else {
                    12
                };
                end_month.saturating_sub(asset.in_service_date.month()) + 1
            } else if disposal_year == Some(tax_year) {
                disposal_date.map(|d| d.month()).unwrap_or(6)
            } else {
                12
            };
            let raw = total_depreciable * Decimal::from(active_months) / life_months;
            let amt = norm_ccy(raw, currency).min(depreciable_cap);
            (Decimal::ZERO, Decimal::ZERO, norm_ccy(amt, currency), recovery_year, "SL")
        }
        DepreciationMethod::Macrs27_5MidMonth | DepreciationMethod::Macrs39MidMonth => {
            // Official IRS Pub. 946 Mid-Month Convention (Tables A-6 & A-7a):
            // 27.5-yr = 330 months, 39-yr = 468 months.
            let life_months = if asset.method == DepreciationMethod::Macrs27_5MidMonth {
                Decimal::from(330)
            } else {
                Decimal::from(468)
            };
            let in_m = Decimal::from(asset.in_service_date.month());
            let months_in_year = if disposal_year == Some(tax_year) {
                let disp_m = Decimal::from(disposal_date.map(|d| d.month()).unwrap_or(6));
                if tax_year == asset.in_service_date.year() {
                    (disp_m - in_m).max(Decimal::ZERO)
                } else {
                    (disp_m - Decimal::new(5, 1)).max(Decimal::ZERO)
                }
            } else if recovery_year == 1 {
                Decimal::new(125, 1) - in_m // 12.5 - month (Jan=11.5 .. Dec=0.5)
            } else {
                Decimal::from(12)
            };
            let raw = asset.cost_basis * months_in_year / life_months;
            let amt = norm_ccy(raw, currency).min(depreciable_cap);
            (Decimal::ZERO, Decimal::ZERO, norm_ccy(amt, currency), recovery_year, "MM")
        }
        macrs => {
            let idx = (recovery_year - 1) as usize;
            let sec179_this_year = if recovery_year == 1 {
                let allowed = sec179_allowed_override.unwrap_or(asset.section_179_election);
                norm_ccy(allowed.min(depreciable_cap), currency)
            } else {
                let allowed = sec179_allowed_override.unwrap_or(Decimal::ZERO);
                norm_ccy(allowed.min(depreciable_cap), currency)
            };
            // IRC § 179(b)(3) / Form 4562: depreciable basis for Bonus & MACRS is reduced by
            // the full elected § 179 amount (current-year allowed plus income-limited carryforward).
            let elected_sec179 = sec179_elected_basis_reduction.unwrap_or(asset.section_179_election);

            let bonus_rate = if asset.bonus_depreciation_elected
                && macrs.is_bonus_eligible()
                && !asset.is_real_property
            {
                let regime = asset
                    .tax_regime
                    .or(run_tax_regime)
                    .unwrap_or_else(|| {
                        DepreciationTaxRegime::default_for_year(asset.in_service_date.year())
                    });
                asset
                    .bonus_depreciation_rate_override
                    .unwrap_or_else(|| {
                        statutory_bonus_depreciation_rate_for_date(asset.in_service_date, regime)
                    })
            } else {
                Decimal::ZERO
            };
            let basis_after_179 = (asset.cost_basis - elected_sec179).max(Decimal::ZERO);
            let bonus_total = norm_ccy(basis_after_179 * bonus_rate, currency);
            let remaining_after_179 = (depreciable_cap
                - sec179_this_year
                - sec179_reserved_carryforward.max(Decimal::ZERO))
            .max(Decimal::ZERO);
            let bonus_this_year = if recovery_year == 1 {
                norm_ccy(bonus_total.min(remaining_after_179), currency)
            } else {
                Decimal::ZERO
            };

            let macrs_basis = (basis_after_179 - bonus_total).max(Decimal::ZERO);
            let remaining_for_regular = (remaining_after_179 - bonus_this_year).max(Decimal::ZERO);
            let (table, conv_code) = if use_mid_quarter {
                let q = calendar_quarter(asset.in_service_date);
                (
                    macrs
                        .macrs_mid_quarter_table(q)
                        .expect("MACRS MQ table present"),
                    "MQ",
                )
            } else {
                (macrs.macrs_table().expect("MACRS HY table present"), "HY")
            };
            let regular = if idx < table.len() && macrs_basis > Decimal::ZERO {
                let pct: Decimal = table[idx].parse().expect("valid IRS MACRS percentage");
                let mut raw = macrs_basis * pct;
                if disposal_year == Some(tax_year) {
                    if use_mid_quarter {
                        let dq = disposal_date.map(calendar_quarter).unwrap_or(1);
                        let mq_frac = match dq {
                            0 => Decimal::new(15, 1) / Decimal::from(12),  // 1.5 / 12
                            1 => Decimal::new(45, 1) / Decimal::from(12),  // 4.5 / 12
                            2 => Decimal::new(75, 1) / Decimal::from(12),  // 7.5 / 12
                            _ => Decimal::new(105, 1) / Decimal::from(12), // 10.5 / 12
                        };
                        raw *= mq_frac;
                    } else {
                        raw /= Decimal::from(2);
                    }
                }
                norm_ccy(norm_ccy(raw, currency).min(remaining_for_regular), currency)
            } else {
                Decimal::ZERO
            };
            (sec179_this_year, bonus_this_year, regular, recovery_year, conv_code)
        }
    }
}

/// Computes exact statutory depreciation `(sec179_part, bonus_plus_regular_depr, recovery_year)` for
/// one asset in `tax_year`, preserving backward compatibility for direct callers.
pub fn compute_asset_year_depreciation(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_year: Option<i32>,
    currency: Currency,
) -> (Decimal, Decimal, u32) {
    let disp_date = disposal_year.map(|dy| {
        asset
            .disposal
            .as_ref()
            .filter(|d| d.disposal_date.year() == dy)
            .map(|d| d.disposal_date)
            .unwrap_or_else(|| NaiveDate::from_ymd_opt(dy, 6, 30).unwrap())
    });
    let (s179, bonus, reg, rec_yr, _) = compute_asset_year_depreciation_detailed(
        asset,
        tax_year,
        prior_accumulated,
        disp_date,
        false,
        None,
        currency,
    );
    (s179, round_ccy(bonus + reg, currency), rec_yr)
}

/// Computes exact IRS MACRS / Section 179 / Bonus / Mid-Quarter / Mid-Month / Straight-Line
/// depreciation for `tax_year` and posts ONE balanced depreciation journal entry with `DimensionTags`.
pub fn post_depreciation_run(
    ws: &BooksWorkspace,
    req: impl Into<PostDepreciationRunV2Request>,
) -> ErpResult<DepreciationRunResult> {
    post_depreciation_run_v2(ws, req.into())
}

pub fn preview_depreciation(
    ws: &BooksWorkspace,
    req: &PostDepreciationRunV2Request,
) -> ErpResult<DepreciationRunResult> {
    let run_id = req.run_id.trim();
    if run_id.is_empty() {
        return Err(ErpError::Validation("run_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        aggregate_id: Some(run_id.to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        let mut prev: DepreciationRunResult = serde_json::from_value(ev.payload)?;
        prev.idempotent_replay = true;
        return Ok(prev);
    }

    let filter_ids: BTreeSet<String> = req
        .asset_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let assets = list_fixed_assets(ws)?;
    let ccy = ws.currency();

    // Determine IRC § 168(d)(3) Mid-Quarter convention per in-service year present in register.
    let mut mq_by_year: BTreeMap<i32, bool> = BTreeMap::new();
    for asset in &assets {
        let yr = asset.in_service_date.year();
        mq_by_year
            .entry(yr)
            .or_insert_with(|| is_mid_quarter_convention_triggered(&assets, yr));
    }
    let mid_quarter_triggered_this_year = mq_by_year.get(&req.tax_year).copied().unwrap_or(false);

    // IRC § 179 annual statutory limit & phaseout cap for assets placed in service in `req.tax_year`.
    let run_regime = req
        .tax_regime
        .unwrap_or_else(|| DepreciationTaxRegime::default_for_year(req.tax_year));
    let (sec179_max, sec179_phaseout) =
        statutory_section_179_limits_for_regime(req.tax_year, run_regime);
    let total_sec179_eligible_placed: Decimal = assets
        .iter()
        .filter(|a| {
            a.in_service_date.year() == req.tax_year
                && !a.is_real_property
                && !a.method.is_mid_month_real_property()
                && !matches!(
                    a.livestock_class,
                    LivestockClass::RaisedBreeding | LivestockClass::FeederResale
                )
        })
        .map(|a| cost_basis_as_of_year(a, req.tax_year))
        .sum();
    let phaseout_reduction = (total_sec179_eligible_placed - sec179_phaseout).max(Decimal::ZERO);
    let mut remaining_dollar_cap = (sec179_max - phaseout_reduction).max(Decimal::ZERO);
    let mut remaining_income_cap = req.business_income_limit.map(|v| v.max(Decimal::ZERO));

    // Collect prior-year depreciation, § 179 deductions, and carryforwards per asset.
    #[derive(Default)]
    struct PriorAssetDeprState {
        prior_total_depreciation: Decimal,
        lines: Vec<PriorDeprLine>,
    }
    let mut prior_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            serde_json::from_value::<DepreciationRunResult>(ev.payload)
                .ok()
                .filter(|r| r.tax_year < req.tax_year)
                .map(|r| (r.tax_year, ev.seq, r))
        })
        .collect();
    prior_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));
    let mut prior_depr_by_asset: BTreeMap<String, PriorAssetDeprState> = BTreeMap::new();
    for (_, _, run) in prior_runs {
        for line in run.lines {
            let st = prior_depr_by_asset.entry(line.asset_id).or_default();
            st.prior_total_depreciation += line.total_depreciation;
            st.lines.push(PriorDeprLine {
                section_179_amount: line.section_179_amount,
                section_179_carryforward: line.section_179_carryforward,
                run_cost_basis: line.ending_accumulated_depreciation + line.ending_adjusted_basis,
            });
        }
    }

    let mut lines = Vec::new();
    let mut total_depr = Decimal::ZERO;
    let mut total_bonus = Decimal::ZERO;
    let mut total_sec179_carryforward = Decimal::ZERO;

    for asset in &assets {
        if !filter_ids.is_empty() && !filter_ids.contains(&asset.asset_id) {
            continue;
        }
        if asset.depreciated_tax_years.contains(&req.tax_year) {
            continue;
        }
        let disp_date = asset.disposal.as_ref().map(|d| d.disposal_date);
        if disp_date.is_some_and(|d| d.year() < req.tax_year) {
            continue;
        }
        let same_year_personal_disposal = disp_date
            .is_some_and(|d| d.year() == asset.in_service_date.year())
            && !matches!(
                asset.method,
                DepreciationMethod::StraightLine
                    | DepreciationMethod::Macrs27_5MidMonth
                    | DepreciationMethod::Macrs39MidMonth
            );
        let use_mq = mq_by_year
            .get(&asset.in_service_date.year())
            .copied()
            .unwrap_or(false);

        let original_cost = norm_ccy(original_cost_basis(asset), ccy);
        let as_of_cost = norm_ccy(cost_basis_as_of_year(asset, req.tax_year), ccy);
        let cleared_partial_accum_as_of: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() <= req.tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();
        let hist = prior_depr_by_asset.get(&asset.asset_id);
        let prior_accum = norm_ccy(
            (hist
                .map(|h| h.prior_total_depreciation)
                .unwrap_or(Decimal::ZERO)
                - cleared_partial_accum_as_of)
                .max(Decimal::ZERO),
            ccy,
        );
        let mut as_of_asset = asset.clone();
        as_of_asset.cost_basis = as_of_cost;
        as_of_asset.accumulated_depreciation = prior_accum;
        as_of_asset.section_179_election =
            scale_basis_pro_rata(asset.section_179_election, as_of_cost, original_cost, ccy);

        let (allowed_179_opt, elected_basis_reduction, line_carryforward) =
            if req.tax_year == asset.in_service_date.year() && !same_year_personal_disposal {
                let desired_179 = if asset.method == DepreciationMethod::Section179 {
                    as_of_cost
                } else {
                    as_of_asset.section_179_election
                };
                if desired_179 > Decimal::ZERO {
                    let elected = desired_179.min(remaining_dollar_cap);
                    remaining_dollar_cap = (remaining_dollar_cap - elected).max(Decimal::ZERO);
                    let allowed = match remaining_income_cap.as_mut() {
                        Some(inc) => {
                            let take = elected.min(*inc);
                            *inc = (*inc - take).max(Decimal::ZERO);
                            take
                        }
                        None => elected,
                    };
                    let cf = round_ccy((elected - allowed).max(Decimal::ZERO), ccy);
                    total_sec179_carryforward += cf;
                    (Some(allowed), elected, cf)
                } else {
                    (None, Decimal::ZERO, Decimal::ZERO)
                }
            } else if req.tax_year > asset.in_service_date.year() {
                let (elected_basis, prior_cf) =
                    if let Some(h) = hist.filter(|h| !h.lines.is_empty()) {
                        scaled_prior_sec179_state(&h.lines, as_of_cost, original_cost, ccy)
                    } else if asset.method == DepreciationMethod::Section179 {
                        (as_of_cost, Decimal::ZERO)
                    } else {
                        (as_of_asset.section_179_election, Decimal::ZERO)
                    };
                if prior_cf > Decimal::ZERO {
                    let cap_by_basis = (as_of_cost - prior_accum).max(Decimal::ZERO);
                    let eligible_cf = prior_cf.min(remaining_dollar_cap).min(cap_by_basis);
                    let allowed_cf = match remaining_income_cap.as_mut() {
                        Some(inc) => {
                            let take = eligible_cf.min(*inc);
                            *inc = (*inc - take).max(Decimal::ZERO);
                            take
                        }
                        None => eligible_cf,
                    };
                    remaining_dollar_cap = (remaining_dollar_cap - allowed_cf).max(Decimal::ZERO);
                    let rem_cf = round_ccy((prior_cf - allowed_cf).max(Decimal::ZERO), ccy);
                    total_sec179_carryforward += rem_cf;
                    (Some(allowed_cf), elected_basis, rem_cf)
                } else {
                    (None, elected_basis, Decimal::ZERO)
                }
            } else {
                (None, Decimal::ZERO, Decimal::ZERO)
            };

        let (sec179, bonus, regular, rec_yr, conv) =
            compute_asset_year_depreciation_with_carryforward(
                &as_of_asset,
                req.tax_year,
                prior_accum,
                disp_date,
                use_mq,
                allowed_179_opt,
                Some(elected_basis_reduction),
                line_carryforward,
                Some(run_regime),
                ccy,
            );
        let total = norm_ccy(sec179 + bonus + regular, ccy);
        if total <= Decimal::ZERO && line_carryforward <= Decimal::ZERO {
            continue;
        }

        let ending_accum = norm_ccy(prior_accum + total, ccy);
        let ending_basis = norm_ccy((as_of_cost - ending_accum).max(Decimal::ZERO), ccy);
        total_depr += total;
        total_bonus += bonus;

        lines.push(DepreciationLineSummary {
            asset_id: asset.asset_id.clone(),
            asset_name: asset.name.clone(),
            method: asset.method,
            recovery_year: rec_yr,
            section_179_amount: sec179,
            bonus_depreciation_amount: bonus,
            regular_depreciation: regular,
            total_depreciation: total,
            section_179_carryforward: line_carryforward,
            convention: conv.to_string(),
            ending_accumulated_depreciation: ending_accum,
            ending_adjusted_basis: ending_basis,
            enterprise_tag: asset.enterprise_tag.clone(),
        });
    }

    Ok(DepreciationRunResult {
        run_id: run_id.to_string(),
        tax_year: req.tax_year,
        posting_date: req.posting_date,
        idempotent_replay: false,
        journal_entry_id: None,
        total_depreciation: norm_ccy(total_depr, ccy),
        total_bonus_depreciation: norm_ccy(total_bonus, ccy),
        section_179_carryforward: norm_ccy(total_sec179_carryforward, ccy),
        mid_quarter_triggered: mid_quarter_triggered_this_year,
        lines,
    })
}

pub fn post_depreciation_run_v2(
    ws: &BooksWorkspace,
    req: PostDepreciationRunV2Request,
) -> ErpResult<DepreciationRunResult> {
    post_reviewed_depreciation(ws, req, None)
}

pub(crate) fn post_reviewed_depreciation(
    ws: &BooksWorkspace,
    req: PostDepreciationRunV2Request,
    reviewed: Option<DepreciationRunResult>,
) -> ErpResult<DepreciationRunResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.depreciate")?;
    let mut result = preview_depreciation(ws, &req)?;
    if result.idempotent_replay {
        return Ok(result);
    }
    if reviewed.is_some_and(|review| review != result) {
        return Err(ErpError::Validation(
            "Depreciation has changed. Review the updated amounts before posting.".into(),
        ));
    }

    let run_id = result.run_id.as_str();
    let ccy = ws.currency();
    let depr_acct = ensure_role_account(
        ws,
        &req.sign_off,
        AccountRole::Depreciation,
        accounts::DEPRECIATION_EXPENSE,
        "Depreciation Expense",
        AccountType::Expense,
        Some("Form 4562 / Schedule C Line 13 / Schedule F Line 14"),
    )?;
    let accum_acct = ensure_role_account(
        ws,
        &req.sign_off,
        AccountRole::ContraAsset,
        accounts::ACCUMULATED_DEPRECIATION,
        "Accumulated Depreciation",
        AccountType::ContraAsset,
        Some("Form 4562 Accumulated Depreciation"),
    )?;

    let mut je_lines = Vec::new();
    for line in &result.lines {
        let total = line.total_depreciation;
        if total.is_zero() {
            continue;
        }
        let sec179 = line.section_179_amount;
        let bonus = line.bonus_depreciation_amount;
        let mut dims = DimensionTags::new()
            .with_tax_line_hint(if sec179 > Decimal::ZERO && bonus > Decimal::ZERO {
                "Form 4562 Part I Section 179 / Part II Sec 168(k) Bonus / Part III MACRS"
            } else if sec179 > Decimal::ZERO {
                "Form 4562 Part I Section 179 / Part III MACRS Depreciation"
            } else if bonus > Decimal::ZERO {
                "Form 4562 Part II Sec 168(k) Bonus / Part III MACRS Depreciation"
            } else {
                "Form 4562 Depreciation Expense"
            })
            .with_custom("asset_id", &line.asset_id)
            .with_custom("depreciation_method", line.method.label())
            .with_custom("convention", &line.convention)
            .with_custom("tax_year", req.tax_year.to_string());
        if let Some(ref ent) = line.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!(
            "{} depreciation for {} ({})",
            req.tax_year, line.asset_name, line.asset_id
        );
        je_lines.push(
            JournalLine::debit(depr_acct.clone(), total, ccy, memo.clone())
                .with_dimensions(dims.clone()),
        );
        je_lines.push(
            JournalLine::credit(accum_acct.clone(), total, ccy, memo).with_dimensions(dims),
        );
    }

    if !je_lines.is_empty() {
        let je_id = format!("DEPR-{run_id}");
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: format!("DEPR:{}:{}", req.tax_year, run_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        result.journal_entry_id = Some(posted.entry.id);
    }

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_depreciation_run",
        run_id,
        "books.depreciation_posted",
        serde_json::to_value(&result)?,
    )
    .with_occurred_at(date_to_utc(req.posting_date));
    ws.store().append(&[ev])?;

    if ws.tenant_db().is_some() {
        if let Ok(updated) = list_fixed_assets(ws) {
            let touched: BTreeSet<&str> =
                result.lines.iter().map(|l| l.asset_id.as_str()).collect();
            for a in &updated {
                if touched.contains(a.asset_id.as_str()) {
                    sync_fixed_asset_to_master(ws, a);
                }
            }
        }
    }
    Ok(result)
}

/// Disposes (sells, trades in, or partially culls) a fixed asset or livestock lot, computing exact
/// IRS Form 4797 Section 1245 ordinary depreciation recapture (`4920`) vs Section 1231 capital
/// gain/loss (`4910`) or Schedule F Line 1 feeder livestock (`4110`).
pub fn dispose_fixed_asset(
    ws: &BooksWorkspace,
    req: impl Into<DisposeFixedAssetV2Request>,
) -> ErpResult<AssetDisposalRecord> {
    dispose_fixed_asset_v2(ws, req.into())
}

/// Concrete-typed v2 disposal entry point supporting partial herd culling and safe opt-in
/// disposal-year depreciation.
pub fn dispose_fixed_asset_v2(
    ws: &BooksWorkspace,
    req: DisposeFixedAssetV2Request,
) -> ErpResult<AssetDisposalRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.dispose")?;
    let did = req.disposal_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("disposal_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        event_type: Some("books.fixed_asset_disposed".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
        if rec.disposal_id == did {
            return Ok(rec);
        }
    }

    let mut asset = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == req.asset_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("fixed asset '{}' not found", req.asset_id))
        })?;
    if asset.disposal.is_some() || asset.status == "disposed" {
        return Err(ErpError::Validation(format!(
            "fixed asset '{}' has already been disposed",
            asset.asset_id
        )));
    }
    if req.disposal_date < asset.in_service_date {
        return Err(ErpError::Validation(format!(
            "disposal_date ({}) precedes asset in_service_date ({})",
            req.disposal_date, asset.in_service_date
        )));
    }

    let ccy = ws.currency();
    let sale_proceeds = round_ccy(req.sale_proceeds, ccy);
    let disposal_costs = round_ccy(req.disposal_costs, ccy);
    if sale_proceeds < Decimal::ZERO || disposal_costs < Decimal::ZERO {
        return Err(ErpError::Validation(
            "sale_proceeds and disposal_costs cannot be negative".into(),
        ));
    }

    // Validate optional partial herd culling head count.
    let (is_partial, pro_rata_frac, culled_head_count) = match req.culled_head_count {
        Some(culled) => {
            if culled == 0 {
                return Err(ErpError::Validation(
                    "culled_head_count must be positive".into(),
                ));
            }
            let rem = asset.remaining_head_count.ok_or_else(|| {
                ErpError::Validation(format!(
                    "fixed asset '{}' does not track head_count; omit culled_head_count for full disposal",
                    asset.asset_id
                ))
            })?;
            if culled > rem {
                return Err(ErpError::Validation(format!(
                    "culled_head_count ({culled}) exceeds remaining head_count ({rem}) on '{}'",
                    asset.asset_id
                )));
            }
            if culled < rem {
                (true, Decimal::from(culled) / Decimal::from(rem), Some(culled))
            } else {
                (false, Decimal::ONE, Some(culled))
            }
        }
        None => (false, Decimal::ONE, asset.remaining_head_count),
    };

    // Safe disposal-year depreciation (T5): ONLY runs when explicitly opted in on V2 AND
    // depreciation for `disposal_date.year()` has NOT already been posted on this asset!
    let mut disposal_year_depr_posted = Decimal::ZERO;
    let disposal_year = req.disposal_date.year();
    if req.auto_post_disposal_year_depreciation
        && !is_partial
        && !asset.depreciated_tax_years.contains(&disposal_year)
        && !matches!(
            asset.livestock_class,
            LivestockClass::RaisedBreeding | LivestockClass::FeederResale
        )
    {
        let all_assets = list_fixed_assets(ws)?;
        let use_mq = is_mid_quarter_convention_triggered(&all_assets, asset.in_service_date.year());
        let original_cost = norm_ccy(original_cost_basis(&asset), ccy);
        let scaled_sec179 =
            scale_basis_pro_rata(asset.section_179_election, asset.cost_basis, original_cost, ccy);
        let (s179, bonus, reg, rec_yr, conv) = compute_asset_year_depreciation_with_carryforward(
            &asset,
            disposal_year,
            asset.accumulated_depreciation,
            Some(req.disposal_date),
            use_mq,
            None,
            Some(scaled_sec179),
            Decimal::ZERO,
            None,
            ccy,
        );
        let disp_depr = round_ccy(s179 + bonus + reg, ccy);
        if disp_depr > Decimal::ZERO {
            let depr_acct = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::Depreciation,
                accounts::DEPRECIATION_EXPENSE,
                "Depreciation Expense",
                AccountType::Expense,
                Some("Form 4562 / Schedule C Line 13 / Schedule F Line 14"),
            )?;
            let accum_acct = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::ContraAsset,
                accounts::ACCUMULATED_DEPRECIATION,
                "Accumulated Depreciation",
                AccountType::ContraAsset,
                Some("Form 4562 Accumulated Depreciation"),
            )?;
            let mut dims = DimensionTags::new()
                .with_tax_line_hint("Form 4562 Disposal-Year Depreciation")
                .with_custom("asset_id", &asset.asset_id)
                .with_custom("depreciation_method", asset.method.label())
                .with_custom("convention", conv)
                .with_custom("tax_year", disposal_year.to_string());
            if let Some(ref ent) = asset.enterprise_tag {
                dims = dims.with_enterprise(ent.clone());
            }
            let memo = format!(
                "{disposal_year} depreciation on disposal of {} ({})",
                asset.name, asset.asset_id
            );
            let disp_run_id = format!("DISP-{did}");
            let mut disp_je_id = None;
            if req.post_to_ledger {
                let entry = JournalEntry {
                    id: format!("DEPR-{disp_run_id}"),
                    company: ws.company().clone(),
                    posting_date: req.disposal_date,
                    document_date: req.disposal_date,
                    period: FiscalPeriod::from_date(req.disposal_date),
                    reference: format!("DEPR-DISP:{}:{}", asset.asset_id, did),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(depr_acct, disp_depr, ccy, memo.clone())
                            .with_dimensions(dims.clone()),
                        JournalLine::credit(accum_acct, disp_depr, ccy, memo)
                            .with_dimensions(dims),
                    ],
                    posted_by: actor.id.clone(),
                };
                let engine = build_finance_engine(ws)?;
                let posted = engine.post_journal(ws.store(), &actor, entry)?;
                disp_je_id = Some(posted.entry.id);
            }
            let ending_accum = round_ccy(asset.accumulated_depreciation + disp_depr, ccy);
            let run_res = DepreciationRunResult {
                run_id: disp_run_id.clone(),
                tax_year: disposal_year,
                posting_date: req.disposal_date,
                idempotent_replay: false,
                journal_entry_id: disp_je_id,
                total_depreciation: disp_depr,
                total_bonus_depreciation: bonus,
                section_179_carryforward: Decimal::ZERO,
                mid_quarter_triggered: use_mq,
                lines: vec![DepreciationLineSummary {
                    asset_id: asset.asset_id.clone(),
                    asset_name: asset.name.clone(),
                    method: asset.method,
                    recovery_year: rec_yr,
                    section_179_amount: s179,
                    bonus_depreciation_amount: bonus,
                    regular_depreciation: reg,
                    total_depreciation: disp_depr,
                    section_179_carryforward: Decimal::ZERO,
                    convention: conv.to_string(),
                    ending_accumulated_depreciation: ending_accum,
                    ending_adjusted_basis: round_ccy(asset.cost_basis - ending_accum, ccy),
                    enterprise_tag: asset.enterprise_tag.clone(),
                }],
            };
            let depr_ev = EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_depreciation_run",
                &disp_run_id,
                "books.depreciation_posted",
                serde_json::to_value(&run_res)?,
            )
            .with_occurred_at(date_to_utc(req.disposal_date));
            ws.store().append(&[depr_ev])?;
            asset.accumulated_depreciation = ending_accum;
            asset.depreciated_tax_years.push(disposal_year);
            disposal_year_depr_posted = disp_depr;
        }
    }

    let disposed_cost_basis = if is_partial {
        round_ccy(asset.cost_basis * pro_rata_frac, ccy)
    } else {
        asset.cost_basis
    };
    let disposed_accum_depr = if is_partial {
        round_ccy(asset.accumulated_depreciation * pro_rata_frac, ccy)
    } else {
        asset.accumulated_depreciation
    };

    let net_proceeds = round_ccy(sale_proceeds - disposal_costs, ccy);
    let adjusted_basis = round_ccy(disposed_cost_basis - disposed_accum_depr, ccy);
    let total_gain_loss = round_ccy(net_proceeds - adjusted_basis, ccy);
    let holding_months = full_months_between(asset.in_service_date, req.disposal_date);
    let required_1231_months = match asset.livestock_class {
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding
            if req.is_cattle_or_horse =>
        {
            24
        }
        _ => 12,
    };
    let is_long_term_1231 = match asset.livestock_class {
        LivestockClass::FeederResale => false,
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding => {
            holding_months >= required_1231_months
        }
        LivestockClass::None => {
            // IRC § 1231(b)(1): held MORE than 1 year (strictly > 12 months).
            req.disposal_date > add_months(asset.in_service_date, 12)
        }
    };

    let (sec1245, sec1231, ordinary, part, classification) =
        if asset.livestock_class == LivestockClass::FeederResale {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                total_gain_loss,
                "Schedule F Part I Line 1".to_string(),
                "Schedule F Line 1 (Livestock Purchased for Resale — Ordinary Farm Income)"
                    .to_string(),
            )
        } else if total_gain_loss > Decimal::ZERO {
            let recapture = total_gain_loss.min(disposed_accum_depr);
            let excess = total_gain_loss - recapture;
            if is_long_term_1231 {
                let (part, cls) = if recapture > Decimal::ZERO && excess > Decimal::ZERO {
                    (
                        "Form 4797 Part III + Part I".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Recapture) + Part I (Sec 1231 Capital Gain)".to_string(),
                    )
                } else if recapture > Decimal::ZERO {
                    (
                        "Form 4797 Part III".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Depreciation Recapture)".to_string(),
                    )
                } else {
                    (
                        "Form 4797 Part I".to_string(),
                        "Form 4797 Part I (Sec 1231 Long-Term Capital Gain)".to_string(),
                    )
                };
                (recapture, excess, recapture, part, cls)
            } else {
                (
                    recapture,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Gain)".to_string(),
                )
            }
        } else if total_gain_loss < Decimal::ZERO {
            if is_long_term_1231 {
                (
                    Decimal::ZERO,
                    total_gain_loss,
                    Decimal::ZERO,
                    "Form 4797 Part I".to_string(),
                    "Form 4797 Part I (Sec 1231 Ordinary Loss)".to_string(),
                )
            } else {
                (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Loss)".to_string(),
                )
            }
        } else {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                "Form 4797".to_string(),
                "Form 4797 (Break-Even Disposition)".to_string(),
            )
        };

    let mut journal_entry_id = None;
    if req.post_to_ledger
        && (net_proceeds != Decimal::ZERO
            || sale_proceeds != Decimal::ZERO
            || disposal_costs != Decimal::ZERO
            || disposed_cost_basis != Decimal::ZERO
            || disposed_accum_depr != Decimal::ZERO)
    {
        let accum_acct = ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::ContraAsset,
            accounts::ACCUMULATED_DEPRECIATION,
            "Accumulated Depreciation",
            AccountType::ContraAsset,
            Some("Form 4562 Accumulated Depreciation"),
        )?;
        let (sec1231_acct, sec1245_acct) = if asset.livestock_class == LivestockClass::FeederResale
        {
            ensure_system_books_account(
                ws,
                &req.sign_off,
                FEEDER_LIVESTOCK_SALES_ACCOUNT,
                "Livestock & Produce Bought for Resale",
                AccountType::Revenue,
                AccountRole::Revenue,
                Some("Schedule F Line 1a"),
            )?;
            ensure_system_books_account(
                ws,
                &req.sign_off,
                FEEDER_LIVESTOCK_COGS_ACCOUNT,
                "Cost of Livestock Bought for Resale",
                AccountType::Expense,
                AccountRole::Cogs,
                Some("Schedule F Line 1b"),
            )?;
            (None, None)
        } else {
            let s1231 = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::Form4797Sec1231,
                small_biz_accounts::FORM_4797_SEC_1231_GAIN_LOSS,
                "Form 4797 Part I — Sec. 1231 Capital Gain / (Loss)",
                AccountType::Revenue,
                Some("Form 4797 Part I"),
            )?;
            let s1245 = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::Form4797Sec1245,
                small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE,
                "Form 4797 Part III — Sec. 1245 Ordinary Recapture",
                AccountType::Revenue,
                Some("Form 4797 Part III"),
            )?;
            if total_gain_loss > Decimal::ZERO && total_gain_loss > sec1245 + sec1231 {
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
                    "Gain on Disposal of Assets (Form 4797)",
                    AccountType::Revenue,
                    AccountRole::Revenue,
                    Some("Form 4797 Gain"),
                )?;
            }
            if total_gain_loss < Decimal::ZERO {
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
                    "Loss on Disposal of Assets (Form 4797)",
                    AccountType::Expense,
                    AccountRole::Expense,
                    Some("Form 4797 Loss"),
                )?;
            }
            (Some(s1231), Some(s1245))
        };

        let catalog = load_accounts_catalog(ws)?;
        let proceeds_acct = require_active_account(&catalog, &req.proceeds_account)?;

        let mut dims = DimensionTags::new()
            .with_tax_line_hint(classification.clone())
            .with_custom("asset_id", &asset.asset_id)
            .with_custom("form_4797_part", &part)
            .with_custom("section_1245_recapture", sec1245.to_string())
            .with_custom("section_1231_gain_loss", sec1231.to_string());
        if let Some(ref ent) = asset.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }

        let mut je_lines = Vec::new();
        if net_proceeds > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    proceeds_acct.code,
                    net_proceeds,
                    ccy,
                    format!("Disposal proceeds — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        } else if net_proceeds < Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    proceeds_acct.code,
                    -net_proceeds,
                    ccy,
                    format!("Net disposal cost outflow — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if disposed_accum_depr > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    accum_acct,
                    disposed_accum_depr,
                    ccy,
                    format!("Clear accumulated depreciation — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if disposed_cost_basis > Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    asset.asset_account.clone(),
                    disposed_cost_basis,
                    ccy,
                    format!("Remove cost basis — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if asset.livestock_class == LivestockClass::FeederResale {
            let mut rev_dims = dims.clone().with_tax_line_hint("Schedule F Line 1a");
            if let Some(hc) = culled_head_count {
                rev_dims = rev_dims.with_custom("head_count", hc.to_string());
            }
            let cogs_dims = dims.with_tax_line_hint("Schedule F Line 1b");
            if sale_proceeds > Decimal::ZERO {
                je_lines.push(
                    JournalLine::credit(
                        FEEDER_LIVESTOCK_SALES_ACCOUNT,
                        sale_proceeds,
                        ccy,
                        format!(
                            "Schedule F Line 1a feeder/resale livestock sales — {}",
                            asset.name
                        ),
                    )
                    .with_dimensions(rev_dims),
                );
            }
            let basis_and_costs = round_ccy(adjusted_basis + disposal_costs, ccy);
            if basis_and_costs > Decimal::ZERO {
                je_lines.push(
                    JournalLine::debit(
                        FEEDER_LIVESTOCK_COGS_ACCOUNT,
                        basis_and_costs,
                        ccy,
                        format!(
                            "Schedule F Line 1b cost basis of feeder/resale livestock sold — {}",
                            asset.name
                        ),
                    )
                    .with_dimensions(cogs_dims),
                );
            }
        } else if total_gain_loss > Decimal::ZERO {
            if sec1245 > Decimal::ZERO
                && let Some(acct) = sec1245_acct
            {
                je_lines.push(
                    JournalLine::credit(
                        acct,
                        sec1245,
                        ccy,
                        format!("Form 4797 Part III Sec. 1245 Recapture — {}", asset.name),
                    )
                    .with_dimensions(dims.clone()),
                );
            }
            if sec1231 > Decimal::ZERO
                && let Some(acct) = sec1231_acct
            {
                je_lines.push(
                    JournalLine::credit(
                        acct,
                        sec1231,
                        ccy,
                        format!("Form 4797 Part I Sec. 1231 Capital Gain — {}", asset.name),
                    )
                    .with_dimensions(dims.clone()),
                );
            }
            let short_term_rem = round_ccy(total_gain_loss - sec1245 - sec1231, ccy);
            if short_term_rem > Decimal::ZERO {
                je_lines.push(
                    JournalLine::credit(
                        GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
                        short_term_rem,
                        ccy,
                        format!("{classification} — {}", asset.name),
                    )
                    .with_dimensions(dims),
                );
            }
        } else if total_gain_loss < Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
                    -total_gain_loss,
                    ccy,
                    format!("{classification} — {}", asset.name),
                )
                .with_dimensions(dims),
            );
        }

        if !je_lines.is_empty() {
            let entry = JournalEntry {
                id: format!("FA-DISP-{did}"),
                company: ws.company().clone(),
                posting_date: req.disposal_date,
                document_date: req.disposal_date,
                period: FiscalPeriod::from_date(req.disposal_date),
                reference: format!("FA-DISP:{}:{}", asset.asset_id, did),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            let engine = build_finance_engine(ws)?;
            let posted = engine.post_journal(ws.store(), &actor, entry)?;
            journal_entry_id = Some(posted.entry.id);
        }
    }

    let record = AssetDisposalRecord {
        disposal_id: did.to_string(),
        asset_id: asset.asset_id.clone(),
        asset_name: asset.name.clone(),
        livestock_class: asset.livestock_class,
        in_service_date: asset.in_service_date,
        disposal_date: req.disposal_date,
        holding_months,
        is_long_term_1231,
        cost_basis: disposed_cost_basis,
        accumulated_depreciation: disposed_accum_depr,
        adjusted_basis,
        sale_proceeds,
        disposal_costs,
        net_proceeds,
        total_gain_loss,
        section_1245_recapture: sec1245,
        section_1231_gain_loss: sec1231,
        ordinary_gain_loss: ordinary,
        form_4797_part: part,
        form_classification: classification,
        culled_head_count,
        is_partial_disposal: is_partial,
        disposal_year_depreciation_posted: disposal_year_depr_posted,
        journal_entry_id,
        notes: req.notes.trim().to_string(),
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        &asset.asset_id,
        "books.fixed_asset_disposed",
        serde_json::to_value(&record)?,
    )
    .with_occurred_at(date_to_utc(req.disposal_date));
    ws.store().append(&[ev])?;

    if ws.tenant_db().is_some() {
        if let Ok(updated) = list_fixed_assets(ws) {
            if let Some(a) = updated.into_iter().find(|x| x.asset_id == asset.asset_id) {
                sync_fixed_asset_to_master(ws, &a);
            }
        }
    }
    Ok(record)
}

/// Lists all registered fixed assets and livestock basis lots with live depreciation & disposal state.
pub fn list_fixed_assets(ws: &BooksWorkspace) -> ErpResult<Vec<FixedAsset>> {
    let mut reg_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        ..Default::default()
    })?;
    reg_events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, FixedAsset> = BTreeMap::new();
    let mut full_disposals: BTreeMap<String, AssetDisposalRecord> = BTreeMap::new();
    let mut partial_disposals: BTreeMap<String, Vec<AssetDisposalRecord>> = BTreeMap::new();
    for ev in reg_events {
        match ev.event_type.as_str() {
            "books.fixed_asset_registered" => {
                let p: FixedAssetRegisteredPayload = serde_json::from_value(ev.payload)?;
                map.insert(
                    p.asset_id.clone(),
                    FixedAsset {
                        asset_id: p.asset_id,
                        name: p.name,
                        category: p.category,
                        in_service_date: p.in_service_date,
                        cost_basis: p.cost_basis,
                        salvage_value: p.salvage_value,
                        method: p.method,
                        useful_life_months: p.useful_life_months,
                        section_179_election: p.section_179_election,
                        section_179_carryforward: Decimal::ZERO,
                        bonus_depreciation_elected: p.bonus_depreciation_elected,
                        bonus_depreciation_rate_override: p.bonus_depreciation_rate_override,
                        tax_regime: p.tax_regime,
                        is_real_property: p.is_real_property,
                        head_count: p.head_count,
                        remaining_head_count: p.head_count,
                        livestock_class: p.livestock_class,
                        asset_account: p.asset_account,
                        enterprise_tag: p.enterprise_tag,
                        serial_or_vin: p.serial_or_vin,
                        notes: p.notes,
                        accumulated_depreciation: Decimal::ZERO,
                        net_book_value: p.cost_basis,
                        depreciated_tax_years: vec![],
                        status: "active".to_string(),
                        acquisition_journal_id: p.acquisition_journal_id,
                        disposal: None,
                        partial_disposals: vec![],
                    },
                );
            }
            "books.fixed_asset_disposed" => {
                let d: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
                if d.is_partial_disposal {
                    partial_disposals
                        .entry(d.asset_id.clone())
                        .or_default()
                        .push(d);
                } else {
                    full_disposals.insert(d.asset_id.clone(), d);
                }
            }
            _ => {}
        }
    }

    let mut depr_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| {
            let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
            Ok((run.tax_year, ev.seq, run))
        })
        .collect::<ErpResult<Vec<_>>>()?;
    depr_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));

    for (_, _, run) in depr_runs {
        for line in run.lines {
            if let Some(asset) = map.get_mut(&line.asset_id) {
                asset.accumulated_depreciation += line.total_depreciation;
                asset.section_179_carryforward = line.section_179_carryforward;
                if !asset.depreciated_tax_years.contains(&run.tax_year) {
                    asset.depreciated_tax_years.push(run.tax_year);
                }
            }
        }
    }

    let ccy = ws.currency();
    for asset in map.values_mut() {
        asset.depreciated_tax_years.sort();
        if let Some(partials) = partial_disposals.remove(&asset.asset_id) {
            for p in &partials {
                asset.cost_basis = round_ccy((asset.cost_basis - p.cost_basis).max(Decimal::ZERO), ccy);
                asset.accumulated_depreciation = round_ccy(
                    (asset.accumulated_depreciation - p.accumulated_depreciation).max(Decimal::ZERO),
                    ccy,
                );
                if let (Some(rem), Some(culled)) = (asset.remaining_head_count, p.culled_head_count) {
                    asset.remaining_head_count = Some(rem.saturating_sub(culled));
                }
            }
            asset.partial_disposals = partials;
        }
        if let Some(d) = full_disposals.remove(&asset.asset_id) {
            asset.status = "disposed".to_string();
            asset.net_book_value = Decimal::ZERO;
            asset.section_179_carryforward = Decimal::ZERO;
            if asset.remaining_head_count.is_some() {
                asset.remaining_head_count = Some(0);
            }
            asset.disposal = Some(d);
        } else {
            asset.net_book_value =
                round_ccy((asset.cost_basis - asset.accumulated_depreciation).max(Decimal::ZERO), ccy);
        }
    }

    Ok(map.into_values().collect())
}

/// Builds a full annual fixed asset, Form 4562 depreciation, and Form 4797 disposition schedule
/// for `tax_year`.
pub fn fixed_asset_schedule(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<FixedAssetSchedule> {
    let assets = list_fixed_assets(ws)?;

    // Collect posted depreciation per `(asset_id, year)` and prior § 179 history.
    let mut posted_by_asset_year: BTreeMap<(String, i32), Decimal> = BTreeMap::new();
    let mut prior_179_by_asset: BTreeMap<String, Vec<PriorDeprLine>> = BTreeMap::new();
    let mut depr_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| {
            let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
            Ok((run.tax_year, ev.seq, run))
        })
        .collect::<ErpResult<Vec<_>>>()?;
    depr_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));
    for (_, _, run) in depr_runs {
        for line in run.lines {
            *posted_by_asset_year
                .entry((line.asset_id.clone(), run.tax_year))
                .or_insert(Decimal::ZERO) += line.total_depreciation;
            if run.tax_year < tax_year {
                prior_179_by_asset
                    .entry(line.asset_id)
                    .or_default()
                    .push(PriorDeprLine {
                        section_179_amount: line.section_179_amount,
                        section_179_carryforward: line.section_179_carryforward,
                        run_cost_basis: line.ending_accumulated_depreciation
                            + line.ending_adjusted_basis,
                    });
            }
        }
    }

    let mut mq_by_year: BTreeMap<i32, bool> = BTreeMap::new();
    for asset in &assets {
        let yr = asset.in_service_date.year();
        mq_by_year
            .entry(yr)
            .or_insert_with(|| is_mid_quarter_convention_triggered(&assets, yr));
    }

    let ccy = ws.currency();
    let mut rows = Vec::new();
    let mut form_4797_disposals = Vec::new();
    let mut total_cost = Decimal::ZERO;
    let mut total_cy_depr = Decimal::ZERO;
    let mut total_accum = Decimal::ZERO;
    let mut total_nbv = Decimal::ZERO;
    let mut total_1245 = Decimal::ZERO;
    let mut total_1231 = Decimal::ZERO;
    let mut total_ord = Decimal::ZERO;

    for asset in assets {
        if asset.in_service_date.year() > tax_year {
            continue;
        }
        let disp_date = asset.disposal.as_ref().map(|d| d.disposal_date);
        let disp_year = disp_date.map(|d| d.year());
        if disp_year.is_some_and(|dy| dy < tax_year) {
            continue;
        }

        let original_cost = norm_ccy(original_cost_basis(&asset), ccy);
        let as_of_cost = norm_ccy(cost_basis_as_of_year(&asset, tax_year), ccy);
        let cleared_accum_before_year: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() < tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();
        let cleared_accum_in_year: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() == tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();

        let posted_before_year: Decimal = posted_by_asset_year
            .iter()
            .filter(|((aid, yr), _)| aid == &asset.asset_id && *yr < tax_year)
            .map(|(_, amt)| *amt)
            .sum();
        let beg_accum = norm_ccy(
            (posted_before_year - cleared_accum_before_year).max(Decimal::ZERO),
            ccy,
        );

        let (cy_depr, cy_posted) = match posted_by_asset_year.get(&(asset.asset_id.clone(), tax_year))
        {
            Some(posted_amt) => (*posted_amt, true),
            None => {
                let use_mq = mq_by_year
                    .get(&asset.in_service_date.year())
                    .copied()
                    .unwrap_or(false);
                let mut as_of_asset = asset.clone();
                as_of_asset.cost_basis = as_of_cost;
                as_of_asset.section_179_election = scale_basis_pro_rata(
                    asset.section_179_election,
                    as_of_cost,
                    original_cost,
                    ccy,
                );
                let prior_accum_for_cap =
                    norm_ccy((beg_accum - cleared_accum_in_year).max(Decimal::ZERO), ccy);
                let prior_lines = prior_179_by_asset.get(&asset.asset_id);
                let (allowed_override, elected_basis) = if tax_year > asset.in_service_date.year() {
                    if let Some(lines) = prior_lines.filter(|l| !l.is_empty()) {
                        let (scaled_elected, scaled_cf) =
                            scaled_prior_sec179_state(lines, as_of_cost, original_cost, ccy);
                        (
                            (scaled_cf > Decimal::ZERO).then_some(scaled_cf),
                            Some(scaled_elected),
                        )
                    } else {
                        (None, Some(as_of_asset.section_179_election))
                    }
                } else {
                    (None, None)
                };
                let (s179, bonus, reg, _, _) = compute_asset_year_depreciation_with_carryforward(
                    &as_of_asset,
                    tax_year,
                    prior_accum_for_cap,
                    disp_date,
                    use_mq,
                    allowed_override,
                    elected_basis,
                    Decimal::ZERO,
                    None,
                    ccy,
                );
                (round_ccy(s179 + bonus + reg, ccy), false)
            }
        };

        let end_accum = norm_ccy(
            (beg_accum + cy_depr - cleared_accum_in_year).max(Decimal::ZERO),
            ccy,
        );
        let adj_basis = norm_ccy((as_of_cost - end_accum).max(Decimal::ZERO), ccy);
        let disposed_this_year = disp_year == Some(tax_year);

        for pd in &asset.partial_disposals {
            if pd.disposal_date.year() == tax_year {
                total_1245 += pd.section_1245_recapture;
                total_1231 += pd.section_1231_gain_loss;
                total_ord += pd.ordinary_gain_loss;
                form_4797_disposals.push(pd.clone());
            }
        }
        if let Some(d) = asset.disposal.clone()
            && disposed_this_year
        {
            total_1245 += d.section_1245_recapture;
            total_1231 += d.section_1231_gain_loss;
            total_ord += d.ordinary_gain_loss;
            form_4797_disposals.push(d);
        }

        if !disposed_this_year {
            total_cost += as_of_cost;
            total_accum += end_accum;
            total_nbv += adj_basis;
        }
        total_cy_depr += cy_depr;

        rows.push(FixedAssetScheduleRow {
            asset_id: asset.asset_id,
            name: asset.name,
            category: asset.category,
            in_service_date: asset.in_service_date,
            method: asset.method,
            livestock_class: asset.livestock_class,
            enterprise_tag: asset.enterprise_tag,
            cost_basis: as_of_cost,
            salvage_value: norm_ccy(asset.salvage_value, ccy),
            beginning_accumulated_depreciation: beg_accum,
            current_year_depreciation: norm_ccy(cy_depr, ccy),
            current_year_posted: cy_posted,
            ending_accumulated_depreciation: end_accum,
            adjusted_tax_basis: if disposed_this_year {
                norm_ccy(Decimal::ZERO, ccy)
            } else {
                adj_basis
            },
            status: if disposed_this_year {
                "disposed".to_string()
            } else {
                "active".to_string()
            },
        });
    }

    Ok(FixedAssetSchedule {
        tax_year,
        rows,
        form_4797_disposals,
        total_cost_basis: norm_ccy(total_cost, ccy),
        total_current_year_depreciation: norm_ccy(total_cy_depr, ccy),
        total_accumulated_depreciation: norm_ccy(total_accum, ccy),
        total_net_book_value: norm_ccy(total_nbv, ccy),
        total_section_1245_recapture: norm_ccy(total_1245, ccy),
        total_section_1231_gain_loss: norm_ccy(total_1231, ccy),
        total_ordinary_gain_loss: norm_ccy(total_ord, ccy),
        statutory_options: Some(StatutoryDepreciationOptions::for_year(tax_year)),
    })
}

// ============================================================================
// 2. Loan & Operating LOC Amortization Subledger
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoanKind {
    TermLoan,
    OperatingLoc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentFrequency {
    #[default]
    Monthly,
    Quarterly,
    SemiAnnual,
    Annual,
}

impl PaymentFrequency {
    pub fn periods_per_year(self) -> u32 {
        match self {
            Self::Monthly => 12,
            Self::Quarterly => 4,
            Self::SemiAnnual => 2,
            Self::Annual => 1,
        }
    }

    pub fn months_per_period(self) -> u32 {
        12 / self.periods_per_year()
    }
}

/// Request to register a Term Loan (`2500`) or Operating Line of Credit (`2310`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterLoanRequest {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    /// Optional explicit liability account (defaults to `2500` for `TermLoan`, `2310` for `OperatingLoc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liability_account: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub original_principal: Decimal,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub credit_limit: Option<Decimal>,
    /// Annual Percentage Rate in percentage points (e.g. `7.25` for 7.25% APR).
    #[serde(alias = "apr", deserialize_with = "de_decimal_flex")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    #[serde(default)]
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    /// Optional proceeds account (e.g. `1100` Bank or `1500` Fixed Assets) to post an origination
    /// financing journal (`Dr proceeds_account / Cr liability_account`) automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proceeds_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    /// Explicit mortgage classification (`Some(true)` routes interest to `MortgageInterest`,
    /// `Some(false)` routes to `LoanInterest`, `None` infers from liability account and metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mortgage: Option<bool>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Live loan / operating LOC subledger record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanRecord {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    pub liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_principal_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_drawn: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_principal_paid: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_interest_paid: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origination_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mortgage: Option<bool>,
    pub notes: String,
    pub status: String,
}

/// Request to record an Operating LOC / credit line draw (`Dr 1100 Bank / Cr 2310 Operating LOC`),
/// tagged as financing so Cash-Basis P&L NEVER counts borrowed cash as income.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanDrawRequest {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default = "default_checking_acct")]
    pub deposit_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanDrawRecord {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub deposit_account: AccountCode,
    pub liability_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub resulting_principal_balance: Decimal,
    pub memo: String,
}

/// Request to record a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) and
/// Interest (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanPaymentRequest {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    /// Optional total payment amount (used to auto-split principal & interest when explicit
    /// `principal_amount`/`interest_amount` are omitted).
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub total_payment: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub principal_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub interest_amount: Option<Decimal>,
    /// When auto-splitting `total_payment`, if `true` calculates Actual/365 accrued interest from
    /// last activity date instead of standard `APR / periods_per_year`.
    #[serde(default)]
    pub use_actual_365_interest: bool,
    #[serde(default = "default_checking_acct")]
    pub pay_from_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanPaymentRecord {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    pub liability_account: AccountCode,
    pub pay_from_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_principal_balance: Decimal,
    pub memo: String,
}

/// One row of a level-payment loan amortization schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmortizationRow {
    pub period_number: u32,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scheduled_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_interest: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LoanRegisteredPayload {
    loan_id: String,
    loan_kind: LoanKind,
    lender_name: String,
    liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    apr_percent: Decimal,
    origination_date: NaiveDate,
    maturity_date: NaiveDate,
    payment_frequency: PaymentFrequency,
    term_periods: Option<u32>,
    origination_journal_id: Option<String>,
    enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    is_mortgage: Option<bool>,
    notes: String,
}

/// Registers a Term Loan (`2500`) or Operating Line of Credit (`2310`) in the vault (idempotent by `loan_id`).
pub fn register_loan(ws: &BooksWorkspace, req: RegisterLoanRequest) -> ErpResult<LoanRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.register")?;
    let lid = req.loan_id.trim();
    if lid.is_empty() {
        return Err(ErpError::Validation("loan_id must not be empty".into()));
    }
    if req.lender_name.trim().is_empty() {
        return Err(ErpError::Validation("lender_name must not be empty".into()));
    }
    if req.maturity_date < req.origination_date {
        return Err(ErpError::Validation(
            "maturity_date cannot precede origination_date".into(),
        ));
    }

    if let Some(existing) = list_loans(ws)?.into_iter().find(|l| l.loan_id == lid) {
        return Ok(existing);
    }

    let ccy = ws.currency();
    let original_principal = round_ccy(req.original_principal, ccy);
    if original_principal < Decimal::ZERO {
        return Err(ErpError::Validation(
            "original_principal cannot be negative".into(),
        ));
    }
    if req.loan_kind == LoanKind::TermLoan && original_principal <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "TermLoan requires positive original_principal".into(),
        ));
    }
    if req.apr_percent < Decimal::ZERO {
        return Err(ErpError::Validation("apr_percent cannot be negative".into()));
    }
    let credit_limit = req.credit_limit.map(|v| round_ccy(v, ccy));
    if let Some(limit) = credit_limit {
        if limit < original_principal {
            return Err(ErpError::Validation(format!(
                "credit_limit ({limit}) cannot be less than original_principal ({original_principal})"
            )));
        }
    }

    let resolved_liab_code = if let Some(explicit) = req
        .liability_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match explicit {
            accounts::LOANS_PAYABLE => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanPayable,
                accounts::LOANS_PAYABLE,
                "Notes & Loans Payable",
                AccountType::Liability,
                Some("Balance Sheet Term Debt"),
            )?,
            accounts::OPERATING_LOC => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::OperatingLoc,
                accounts::OPERATING_LOC,
                "Operating Line of Credit",
                AccountType::Liability,
                Some("Balance Sheet Revolving Operating LOC"),
            )?,
            other => AccountCode::from(other),
        }
    } else {
        match req.loan_kind {
            LoanKind::TermLoan => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanPayable,
                accounts::LOANS_PAYABLE,
                "Notes & Loans Payable",
                AccountType::Liability,
                Some("Balance Sheet Term Debt"),
            )?,
            LoanKind::OperatingLoc => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::OperatingLoc,
                accounts::OPERATING_LOC,
                "Operating Line of Credit",
                AccountType::Liability,
                Some("Balance Sheet Revolving Operating LOC"),
            )?,
        }
    };

    let catalog = load_accounts_catalog(ws)?;
    let liab_acct = require_active_account(&catalog, resolved_liab_code.as_str())?;
    if liab_acct.account_type != AccountType::Liability {
        return Err(ErpError::Validation(format!(
            "loan liability_account '{}' must be a Liability account",
            liab_acct.code.as_str()
        )));
    }

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut orig_je_id = None;
    if let Some(ref proc_code) = req
        .proceeds_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && original_principal > Decimal::ZERO
    {
        let proc_acct = require_active_account(&catalog, proc_code)?;
        let mut dims = DimensionTags::new()
            .with_class("financing")
            .with_tax_line_hint("Non-taxable loan origination proceeds (Balance Sheet financing)")
            .with_custom("cash_flow_activity", "financing")
            .with_custom("financing_non_income", "true")
            .with_custom("loan_id", lid);
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Loan origination {} — {}", lid, req.lender_name.trim());
        let entry = JournalEntry {
            id: format!("LOAN-ORIG-{lid}"),
            company: ws.company().clone(),
            posting_date: req.origination_date,
            document_date: req.origination_date,
            period: FiscalPeriod::from_date(req.origination_date),
            reference: format!("LOAN-ORIG:{lid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(proc_acct.code, original_principal, ccy, memo.clone())
                    .with_dimensions(dims.clone()),
                JournalLine::credit(liab_acct.code.clone(), original_principal, ccy, memo)
                    .with_dimensions(dims),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        orig_je_id = Some(posted.entry.id);
    }

    let payload = LoanRegisteredPayload {
        loan_id: lid.to_string(),
        loan_kind: req.loan_kind,
        lender_name: req.lender_name.trim().to_string(),
        liability_account: liab_acct.code.clone(),
        original_principal,
        credit_limit,
        apr_percent: req.apr_percent,
        origination_date: req.origination_date,
        maturity_date: req.maturity_date,
        payment_frequency: req.payment_frequency,
        term_periods: req.term_periods,
        origination_journal_id: orig_je_id.clone(),
        enterprise_tag: ent_tag.clone(),
        is_mortgage: req.is_mortgage,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        lid,
        "books.loan_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.origination_date));
    ws.store().append(&[ev])?;

    let loan_rec = LoanRecord {
        loan_id: payload.loan_id,
        loan_kind: payload.loan_kind,
        lender_name: payload.lender_name,
        liability_account: payload.liability_account,
        original_principal: payload.original_principal,
        credit_limit: payload.credit_limit,
        apr_percent: payload.apr_percent,
        origination_date: payload.origination_date,
        maturity_date: payload.maturity_date,
        payment_frequency: payload.payment_frequency,
        term_periods: payload.term_periods,
        current_principal_balance: payload.original_principal,
        total_drawn: payload.original_principal,
        total_principal_paid: Decimal::ZERO,
        total_interest_paid: Decimal::ZERO,
        last_activity_date: Some(payload.origination_date),
        origination_journal_id: payload.origination_journal_id,
        enterprise_tag: payload.enterprise_tag,
        is_mortgage: payload.is_mortgage,
        notes: payload.notes,
        status: "active".to_string(),
    };
    sync_loan_to_master(ws, &loan_rec);
    Ok(loan_rec)
}

fn is_mortgage_loan(
    loan: &LoanRecord,
    catalog: Option<&BTreeMap<AccountCode, BooksAccount>>,
) -> bool {
    if let Some(explicit) = loan.is_mortgage {
        return explicit;
    }
    if bomcad_finance::sap_alpha_strip(loan.liability_account.as_str()) == "2530" {
        return true;
    }
    if let Some(cat) = catalog
        && cat
            .get(&loan.liability_account)
            .is_some_and(|a| a.name.to_ascii_lowercase().contains("mortgage"))
    {
        return true;
    }
    let text = format!("{} {} {}", loan.loan_id, loan.lender_name, loan.notes).to_ascii_lowercase();
    text.contains("mortgage")
        || text.contains("real estate")
        || text.contains("real-estate")
        || text.contains("land loan")
        || text.contains("farmland")
        || text.contains("farm land")
        || text.contains("form 1098")
}

fn sync_loan_to_master(ws: &BooksWorkspace, loan: &LoanRecord) {
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
    let catalog = load_accounts_catalog(ws).ok();
    let int_role = if is_mortgage_loan(loan, catalog.as_ref()) {
        AccountRole::MortgageInterest
    } else {
        AccountRole::LoanInterest
    };
    let interest_acct = resolve_account_by_role(ws, int_role, accounts::INTEREST_EXPENSE)
        .unwrap_or_else(|_| AccountCode::from(accounts::INTEREST_EXPENSE));
    let rec = MasterLoanRecord {
        id: loan.loan_id.clone(),
        company: ws.company().clone(),
        lender_vendor_id: None,
        name: format!("{} ({})", loan.lender_name, loan.loan_id),
        kind: match loan.loan_kind {
            LoanKind::TermLoan => MasterLoanKind::TermLoan,
            LoanKind::OperatingLoc => MasterLoanKind::OperatingLoc,
        },
        liability_account: loan.liability_account.clone(),
        interest_expense_account: interest_acct,
        original_principal: loan.original_principal,
        current_balance: loan.current_principal_balance,
        credit_limit: loan.credit_limit,
        annual_interest_rate_pct: loan.apr_percent,
        origination_date: loan.origination_date,
        maturity_date: Some(loan.maturity_date),
        payment_frequency: match loan.payment_frequency {
            PaymentFrequency::Monthly => MasterPaymentFrequency::Monthly,
            PaymentFrequency::Quarterly => MasterPaymentFrequency::Quarterly,
            PaymentFrequency::SemiAnnual => MasterPaymentFrequency::SemiAnnual,
            PaymentFrequency::Annual => MasterPaymentFrequency::Annual,
        },
        status: if loan.status == "paid_off" {
            MasterLoanStatus::PaidOff
        } else {
            MasterLoanStatus::Active
        },
    };
    let _ = tenant_db.with_writer_tx(|tx| {
        match MasterStore::get::<MasterLoanRecord>(tx, &rec.id)? {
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

/// Records an Operating LOC / loan draw (`Dr 1100 Bank / Cr 2310 Operating LOC`), explicitly tagged
/// with financing dimensions (`class = "financing"`, `cash_flow_activity = "financing"`,
/// `financing_non_income = "true"`) so Cash-Basis P&L never mistakes borrowed cash for revenue.
pub fn record_loan_draw(ws: &BooksWorkspace, req: RecordLoanDrawRequest) -> ErpResult<LoanDrawRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.draw")?;
    let did = req.draw_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("draw_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_drawn".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: LoanDrawRecord = serde_json::from_value(ev.payload)?;
        if rec.draw_id == did {
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;

    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation("loan draw amount must be positive".into()));
    }
    let resulting_balance = round_ccy(loan.current_principal_balance + amount, ccy);
    if let Some(limit) = loan.credit_limit
        && resulting_balance > limit
    {
        return Err(ErpError::Validation(format!(
            "loan draw of {amount} would push balance ({resulting_balance}) over credit_limit ({limit})"
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let dep_acct = require_active_account(&catalog, &req.deposit_account)?;

    let mut dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-taxable Operating LOC / loan draw (Balance Sheet financing)")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("financing_non_income", "true")
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        dims = dims.with_enterprise(ent.clone());
    }

    let memo = if req.memo.trim().is_empty() {
        format!("Operating LOC draw {} — {}", did, loan.lender_name)
    } else {
        req.memo.trim().to_string()
    };

    let je_id = format!("LOAN-DRAW-{did}");
    let entry = JournalEntry {
        id: je_id,
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-DRAW:{}:{}", loan.loan_id, did),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(dep_acct.code.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims.clone()),
            JournalLine::credit(loan.liability_account.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let rec = LoanDrawRecord {
        draw_id: did.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        amount,
        deposit_account: dep_acct.code,
        liability_account: loan.liability_account,
        journal_entry_id: posted.entry.id,
        resulting_principal_balance: resulting_balance,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        &loan.loan_id,
        "books.loan_drawn",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    if ws.tenant_db().is_some() {
        if let Ok(updated) = list_loans(ws) {
            if let Some(l) = updated.into_iter().find(|x| x.loan_id == rec.loan_id) {
                sync_loan_to_master(ws, &l);
            }
        }
    }
    Ok(rec)
}

/// Records a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) + Interest
/// (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
/// Accepts explicit `principal_amount`/`interest_amount` OR auto-splits `total_payment` by APR.
pub fn record_loan_payment(
    ws: &BooksWorkspace,
    req: RecordLoanPaymentRequest,
) -> ErpResult<LoanPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.pay")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
        if rec.payment_id == pid {
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;

    let ccy = ws.currency();
    let (principal, interest) = match (req.principal_amount, req.interest_amount, req.total_payment)
    {
        (Some(p), Some(i), opt_tot) => {
            let p = round_ccy(p, ccy);
            let i = round_ccy(i, ccy);
            if p < Decimal::ZERO || i < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "principal_amount and interest_amount cannot be negative".into(),
                ));
            }
            if let Some(t) = opt_tot {
                let t = round_ccy(t, ccy);
                if t != p + i {
                    return Err(ErpError::Validation(format!(
                        "total_payment ({t}) != principal_amount ({p}) + interest_amount ({i})"
                    )));
                }
            }
            (p, i)
        }
        (None, None, Some(tot)) => {
            let tot = round_ccy(tot, ccy);
            if tot <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "total_payment must be positive".into(),
                ));
            }
            let rate = loan.apr_percent / Decimal::from(100);
            let computed_interest = if req.use_actual_365_interest {
                let anchor = loan.last_activity_date.unwrap_or(loan.origination_date);
                let days = (req.date - anchor).num_days().max(0);
                round_ccy(
                    loan.current_principal_balance * rate * Decimal::from(days)
                        / Decimal::from(365),
                    ccy,
                )
            } else {
                let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
                round_ccy(loan.current_principal_balance * rate / ppy, ccy)
            };
            let interest = computed_interest.min(tot);
            let principal = round_ccy(tot - interest, ccy);
            if principal > loan.current_principal_balance {
                return Err(ErpError::Validation(format!(
                    "computed principal payment ({principal}) exceeds current principal balance ({})",
                    loan.current_principal_balance
                )));
            }
            (principal, interest)
        }
        (Some(p), None, Some(tot)) => {
            let p = round_ccy(p, ccy);
            let tot = round_ccy(tot, ccy);
            if p < Decimal::ZERO || tot < p {
                return Err(ErpError::Validation(
                    "invalid principal_amount vs total_payment".into(),
                ));
            }
            (p, round_ccy(tot - p, ccy))
        }
        (None, Some(i), Some(tot)) => {
            let i = round_ccy(i, ccy);
            let tot = round_ccy(tot, ccy);
            if i < Decimal::ZERO || tot < i {
                return Err(ErpError::Validation(
                    "invalid interest_amount vs total_payment".into(),
                ));
            }
            (round_ccy(tot - i, ccy), i)
        }
        _ => {
            return Err(ErpError::Validation(
                "record_loan_payment requires either `total_payment` or both `principal_amount` and `interest_amount`".into(),
            ));
        }
    };

    let total_payment = round_ccy(principal + interest, ccy);
    if total_payment <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "loan payment total must be positive".into(),
        ));
    }
    if principal > loan.current_principal_balance {
        return Err(ErpError::Validation(format!(
            "principal_amount ({principal}) exceeds remaining principal balance ({})",
            loan.current_principal_balance
        )));
    }

    let catalog_check = load_accounts_catalog(ws)?;
    let mortgage_loan = is_mortgage_loan(&loan, Some(&catalog_check));
    let interest_acct = if mortgage_loan {
        if let Some(m_acct) = catalog_check
            .values()
            .find(|a| a.active && a.role == AccountRole::MortgageInterest)
        {
            m_acct.code.clone()
        } else {
            ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanInterest,
                accounts::INTEREST_EXPENSE,
                "Interest Expense",
                AccountType::Expense,
                Some("Schedule C Line 16 / Schedule F Line 21 Interest"),
            )?
        }
    } else {
        ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::LoanInterest,
            accounts::INTEREST_EXPENSE,
            "Interest Expense",
            AccountType::Expense,
            Some("Schedule C Line 16 / Schedule F Line 21 Interest"),
        )?
    };

    let catalog = load_accounts_catalog(ws)?;
    let pay_acct = require_active_account(&catalog, &req.pay_from_account)?;

    let memo = if req.memo.trim().is_empty() {
        format!(
            "Loan payment {} — {} (P={}, I={})",
            pid, loan.lender_name, principal, interest
        )
    } else {
        req.memo.trim().to_string()
    };

    let mut princ_dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-deductible loan principal repayment")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("loan_id", &loan.loan_id);
    let mut int_dims = DimensionTags::new()
        .with_tax_line_hint(if mortgage_loan {
            "Schedule F Line 21a / Mortgage Interest Paid to Banks"
        } else {
            "Schedule C Line 16 / Schedule F Line 21b Operating Interest"
        })
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        princ_dims = princ_dims.with_enterprise(ent.clone());
        int_dims = int_dims.with_enterprise(ent.clone());
    }

    let mut je_lines = Vec::new();
    if principal > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                loan.liability_account.clone(),
                principal,
                ccy,
                format!("Principal repayment — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(princ_dims),
        );
    }
    if interest > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                interest_acct,
                interest,
                ccy,
                format!("Interest expense — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(int_dims),
        );
    }
    je_lines.push(JournalLine::credit(
        pay_acct.code.clone(),
        total_payment,
        ccy,
        memo.clone(),
    ));

    let entry = JournalEntry {
        id: format!("LOAN-PAY-{pid}"),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-PAY:{}:{}", loan.loan_id, pid),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let remaining = round_ccy(loan.current_principal_balance - principal, ccy);
    let rec = LoanPaymentRecord {
        payment_id: pid.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        total_payment,
        principal_amount: principal,
        interest_amount: interest,
        liability_account: loan.liability_account,
        pay_from_account: pay_acct.code,
        journal_entry_id: posted.entry.id,
        remaining_principal_balance: remaining,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        &loan.loan_id,
        "books.loan_payment_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    if ws.tenant_db().is_some() {
        if let Ok(updated) = list_loans(ws) {
            if let Some(l) = updated.into_iter().find(|x| x.loan_id == rec.loan_id) {
                sync_loan_to_master(ws, &l);
            }
        }
    }
    Ok(rec)
}

fn load_reversed_journal_ids(ws: &BooksWorkspace) -> ErpResult<HashSet<String>> {
    let mut reversed_je_ids: HashSet<String> = HashSet::new();
    let journal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    for ev in journal_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
            if let Some(orig) = je.reverses_entry_id {
                reversed_je_ids.insert(orig);
            }
        }
    }
    Ok(reversed_je_ids)
}

/// Re-synchronizes any loan in `MasterStore` impacted by a reversed journal entry
/// (such as a reversed loan payment or operating LOC draw). Returns `true` if one or
/// more loans were matched and re-synced.
pub fn resync_loan_by_journal_entry(
    ws: &BooksWorkspace,
    reversed_je_id: &str,
) -> ErpResult<bool> {
    let target_je = reversed_je_id.trim();
    if target_je.is_empty() {
        return Ok(false);
    }
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        ..Default::default()
    })?;
    let mut impacted_loan_ids: BTreeSet<String> = BTreeSet::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.loan_drawn" => {
                if let Ok(d) = serde_json::from_value::<LoanDrawRecord>(ev.payload)
                    && d.journal_entry_id == target_je
                {
                    impacted_loan_ids.insert(d.loan_id);
                }
            }
            "books.loan_payment_recorded" => {
                if let Ok(p) = serde_json::from_value::<LoanPaymentRecord>(ev.payload)
                    && p.journal_entry_id == target_je
                {
                    impacted_loan_ids.insert(p.loan_id);
                }
            }
            "books.loan_registered" => {
                if let Ok(r) = serde_json::from_value::<LoanRegisteredPayload>(ev.payload)
                    && r.origination_journal_id.as_deref() == Some(target_je)
                {
                    impacted_loan_ids.insert(r.loan_id);
                }
            }
            _ => {}
        }
    }
    if impacted_loan_ids.is_empty() {
        return Ok(false);
    }
    let loans = list_loans(ws)?;
    for loan in loans {
        if impacted_loan_ids.contains(&loan.loan_id) {
            sync_loan_to_master(ws, &loan);
        }
    }
    Ok(true)
}

/// Re-synchronizes every loan in `ws` to `MasterStore` using live event-sourced balances.
pub fn resync_all_loans_to_master(ws: &BooksWorkspace) -> ErpResult<()> {
    for loan in list_loans(ws)? {
        sync_loan_to_master(ws, &loan);
    }
    Ok(())
}

/// Lists all recorded loan draw events (optionally filtered to a single `loan_id` or `tax_year`).
pub fn list_loan_draws(
    ws: &BooksWorkspace,
    loan_id: Option<&str>,
    tax_year: Option<i32>,
) -> ErpResult<Vec<LoanDrawRecord>> {
    let reversed_je_ids = load_reversed_journal_ids(ws)?;
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_drawn".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: LoanDrawRecord = serde_json::from_value(ev.payload)?;
        if reversed_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        if loan_id.is_some_and(|id| rec.loan_id != id) {
            continue;
        }
        if tax_year.is_some_and(|yr| rec.date.year() != yr) {
            continue;
        }
        out.push(rec);
    }
    Ok(out)
}

/// Lists all recorded loan payment events (optionally filtered to a single `loan_id` or `tax_year`).
pub fn list_loan_payments(
    ws: &BooksWorkspace,
    loan_id: Option<&str>,
    tax_year: Option<i32>,
) -> ErpResult<Vec<LoanPaymentRecord>> {
    let reversed_je_ids = load_reversed_journal_ids(ws)?;
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_payment_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
        if reversed_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        if loan_id.is_some_and(|id| rec.loan_id != id) {
            continue;
        }
        if tax_year.is_some_and(|yr| rec.date.year() != yr) {
            continue;
        }
        out.push(rec);
    }
    Ok(out)
}
/// Computes an exact level-payment amortization schedule for a [`LoanRecord`], settling the
/// final payment to an exact `$0.00` ending balance with zero penny drift.
pub fn amortization_schedule(loan: &LoanRecord) -> ErpResult<Vec<AmortizationRow>> {
    let principal = if loan.original_principal > Decimal::ZERO {
        loan.original_principal
    } else {
        loan.current_principal_balance
    };
    if principal <= Decimal::ZERO {
        return Ok(vec![]);
    }

    let months_per_period = loan.payment_frequency.months_per_period();
    let total_months = full_months_between(loan.origination_date, loan.maturity_date).max(1) as u32;
    let n = loan
        .term_periods
        .filter(|&t| t > 0)
        .unwrap_or_else(|| total_months.div_ceil(months_per_period).max(1));

    let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
    let periodic_rate = loan.apr_percent / Decimal::from(100) / ppy;

    let level_payment = if periodic_rate.is_zero() {
        round_ccy(principal / Decimal::from(n), Currency::USD)
    } else {
        let p_f = principal
            .to_string()
            .parse::<f64>()
            .map_err(|e| ErpError::Validation(format!("invalid principal decimal: {e}")))?;
        let r_f = periodic_rate
            .to_string()
            .parse::<f64>()
            .map_err(|e| ErpError::Validation(format!("invalid rate decimal: {e}")))?;
        let denom = 1.0 - (1.0 + r_f).powi(-(n as i32));
        let pmt_f = if denom.abs() < 1e-12 {
            p_f / (n as f64)
        } else {
            p_f * r_f / denom
        };
        Decimal::from_str_exact(&format!("{pmt_f:.2}"))
            .or_else(|_| Decimal::try_from(pmt_f).map(|d| round_ccy(d, Currency::USD)))
            .map_err(|e| ErpError::Validation(format!("failed to compute scheduled payment: {e}")))?
    };

    let mut rows = Vec::with_capacity(n as usize);
    let mut balance = round_ccy(principal, Currency::USD);
    let mut cum_interest = Decimal::ZERO;

    for period in 1..=n {
        if balance <= Decimal::ZERO {
            break;
        }
        let due_date = add_months(loan.origination_date, period * months_per_period);
        let interest = round_ccy(balance * periodic_rate, Currency::USD);
        let (principal_part, sched_pmt) = if period == n {
            (balance, round_ccy(balance + interest, Currency::USD))
        } else {
            let p = (level_payment - interest).max(Decimal::ZERO).min(balance);
            (p, round_ccy(p + interest, Currency::USD))
        };
        let ending = round_ccy(balance - principal_part, Currency::USD);
        cum_interest = round_ccy(cum_interest + interest, Currency::USD);

        rows.push(AmortizationRow {
            period_number: period,
            due_date,
            beginning_balance: balance,
            scheduled_payment: sched_pmt,
            principal_amount: principal_part,
            interest_amount: interest,
            ending_balance: ending,
            cumulative_interest: cum_interest,
        });
        balance = ending;
    }

    Ok(rows)
}

/// Lists all registered loans and Operating LOCs with live drawn/paid balances.
pub fn list_loans(ws: &BooksWorkspace) -> ErpResult<Vec<LoanRecord>> {
    let reversed_je_ids = load_reversed_journal_ids(ws)?;
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let ccy = ws.currency();
    let mut map: BTreeMap<String, LoanRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.loan_registered" => {
                let p: LoanRegisteredPayload = serde_json::from_value(ev.payload)?;
                map.insert(
                    p.loan_id.clone(),
                    LoanRecord {
                        loan_id: p.loan_id,
                        loan_kind: p.loan_kind,
                        lender_name: p.lender_name,
                        liability_account: p.liability_account,
                        original_principal: p.original_principal,
                        credit_limit: p.credit_limit,
                        apr_percent: p.apr_percent,
                        origination_date: p.origination_date,
                        maturity_date: p.maturity_date,
                        payment_frequency: p.payment_frequency,
                        term_periods: p.term_periods,
                        current_principal_balance: p.original_principal,
                        total_drawn: p.original_principal,
                        total_principal_paid: Decimal::ZERO,
                        total_interest_paid: Decimal::ZERO,
                        last_activity_date: Some(p.origination_date),
                        origination_journal_id: p.origination_journal_id,
                        enterprise_tag: p.enterprise_tag,
                        is_mortgage: p.is_mortgage,
                        notes: p.notes,
                        status: "active".to_string(),
                    },
                );
            }
            "books.loan_drawn" => {
                let d: LoanDrawRecord = serde_json::from_value(ev.payload)?;
                if reversed_je_ids.contains(&d.journal_entry_id) {
                    continue;
                }
                if let Some(loan) = map.get_mut(&d.loan_id) {
                    loan.total_drawn = round_ccy(loan.total_drawn + d.amount, ccy);
                    loan.current_principal_balance =
                        round_ccy(loan.current_principal_balance + d.amount, ccy);
                    loan.last_activity_date = Some(
                        loan.last_activity_date
                            .map_or(d.date, |prev| prev.max(d.date)),
                    );
                }
            }
            "books.loan_payment_recorded" => {
                let p: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
                if reversed_je_ids.contains(&p.journal_entry_id) {
                    continue;
                }
                if let Some(loan) = map.get_mut(&p.loan_id) {
                    loan.total_principal_paid =
                        round_ccy(loan.total_principal_paid + p.principal_amount, ccy);
                    loan.total_interest_paid =
                        round_ccy(loan.total_interest_paid + p.interest_amount, ccy);
                    loan.current_principal_balance =
                        round_ccy(loan.current_principal_balance - p.principal_amount, ccy)
                            .max(Decimal::ZERO);
                    loan.last_activity_date = Some(
                        loan.last_activity_date
                            .map_or(p.date, |prev| prev.max(p.date)),
                    );
                }
            }
            _ => {}
        }
    }

    for loan in map.values_mut() {
        loan.status = if loan.loan_kind == LoanKind::TermLoan
            && loan.current_principal_balance.is_zero()
        {
            "paid_off".to_string()
        } else {
            "active".to_string()
        };
    }

    Ok(map.into_values().collect())
}

// ============================================================================
// 3. IRS 1099-NEC & 1099-MISC (Box 1 Rent) Vendor Tracker
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VendorEntityType {
    Individual,
    SoleProp,
    Partnership,
    Llc,
    SCorp,
    CCorp,
}

impl VendorEntityType {
    pub fn is_corporate_exempt_default(self) -> bool {
        matches!(self, Self::SCorp | Self::CCorp)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form1099Type {
    /// Form 1099-NEC Box 1 (Nonemployee Compensation: custom harvesters, arborists, freelancers).
    Nec,
    /// Form 1099-MISC Box 1 (Rents: cash-rent landlords, equipment/shop leases).
    MiscRent,
    /// Form 1099-MISC Box 6 (Medical and Health Care Payments, including veterinary clinics).
    #[serde(alias = "misc_box6", alias = "misc_box_6", alias = "medical")]
    MiscMedical,
}

impl Form1099Type {
    pub fn box_label(self) -> &'static str {
        match self {
            Self::Nec => "Form 1099-NEC Box 1 (Nonemployee Compensation)",
            Self::MiscRent => "Form 1099-MISC Box 1 (Rents)",
            Self::MiscMedical => "1099-MISC Box 6 (Medical and Health Care Payments)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentChannel {
    Check,
    Ach,
    Cash,
    Wire,
    /// Excluded from 1099-NEC/MISC under IRC § 6050W (reported on Form 1099-K by card issuer).
    CreditCard,
    /// PayPal / Stripe / Venmo / Square PSE: excluded under IRC § 6050W (Form 1099-K).
    ThirdPartyNetwork,
}

impl PaymentChannel {
    pub fn is_1099_k_excluded(self) -> bool {
        matches!(self, Self::CreditCard | Self::ThirdPartyNetwork)
    }
}

/// Request to create or update a vendor's W-9 / 1099 tax profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertVendorTaxProfileRequest {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    #[serde(default = "default_true_flag")]
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    /// IRS § 6045(f) / § 6041 exception: attorneys and medical providers are 1099-reportable
    /// even when organized as a C-Corp or S-Corp.
    #[serde(default)]
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default)]
    pub w9_on_file: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorTaxProfile {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub w9_on_file: bool,
}

impl VendorTaxProfile {
    pub fn is_exempt_corporate_entity(&self) -> bool {
        self.entity_type.is_corporate_exempt_default()
            && !self.is_attorney_or_medical
            && self.form_1099_type != Form1099Type::MiscMedical
    }
}

/// Request to record a direct vendor disbursement (e.g., cash-rent landlord check or contractor
/// ACH/card payment) posting a balanced expense journal and tracking payment channel for 1099s.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordVendorPaymentRequest {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: String,
    #[serde(default = "default_checking_acct")]
    pub paid_from_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorPaymentRecord {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: AccountCode,
    pub paid_from_account: AccountCode,
    pub journal_entry_id: String,
    pub memo: String,
}

/// Per-vendor aggregated 1099 line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vendor1099Line {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub form_1099_type: Form1099Type,
    pub box_label: String,
    pub is_attorney_or_medical: bool,
    pub w9_on_file: bool,
    #[serde(default)]
    pub missing_w9: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub reportable_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_or_pse_amount: Decimal,
    pub payment_count: usize,
    pub meets_threshold: bool,
    pub reportable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_reason: Option<String>,
}

/// Complete IRS 1099-NEC, 1099-MISC Box 1 (Rent), and 1099-MISC Box 6 (Medical/Vet) summary for `tax_year`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099Summary {
    pub tax_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub reporting_threshold: Decimal,
    /// Eligible vendors meeting threshold reportable on Form 1099-NEC Box 1.
    pub nec_vendors: Vec<Vendor1099Line>,
    /// Eligible vendors meeting threshold reportable on Form 1099-MISC Box 1 (Rents).
    pub misc_rent_vendors: Vec<Vendor1099Line>,
    /// Eligible medical and veterinary vendors meeting threshold reportable on Form 1099-MISC Box 6.
    #[serde(default)]
    pub misc_medical_vendors: Vec<Vendor1099Line>,
    /// Eligible vendors whose cash/check/ACH payments stayed below the reporting threshold.
    pub below_threshold_vendors: Vec<Vendor1099Line>,
    /// C-Corp / S-Corp vendors excluded under IRS corporate exemption (non-attorney/non-medical).
    pub excluded_corporate_vendors: Vec<Vendor1099Line>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_1099_misc_medical: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_1099k_total: Decimal,
    #[serde(default)]
    pub missing_w9_vendor_ids: Vec<String>,
    pub compliance_note: String,
}

/// Persists or updates a vendor's W-9 / 1099 tax profile (`books.vendor_tax_profile_upserted`).
pub fn upsert_vendor_tax_profile(
    ws: &BooksWorkspace,
    req: UpsertVendorTaxProfileRequest,
) -> ErpResult<VendorTaxProfile> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.tax_profile.upsert")?;
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }
    if req.legal_name.trim().is_empty() {
        return Err(ErpError::Validation("legal_name must not be empty".into()));
    }

    let profile = VendorTaxProfile {
        vendor_id: vid.to_string(),
        legal_name: req.legal_name.trim().to_string(),
        tin_or_ein: req.tin_or_ein.trim().to_string(),
        entity_type: req.entity_type,
        track_1099: req.track_1099,
        form_1099_type: req.form_1099_type,
        is_attorney_or_medical: req.is_attorney_or_medical,
        address: req
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        w9_on_file: req.w9_on_file,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_tax_profile",
        vid,
        "books.vendor_tax_profile_upserted",
        serde_json::to_value(&profile)?,
    );
    ws.store().append(&[ev])?;
    Ok(profile)
}

/// Lists all persisted vendor W-9 / 1099 tax profiles (latest state per `vendor_id`).
pub fn list_vendor_tax_profiles(ws: &BooksWorkspace) -> ErpResult<Vec<VendorTaxProfile>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_tax_profile".to_string()),
        event_type: Some("books.vendor_tax_profile_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, VendorTaxProfile> = BTreeMap::new();
    for ev in events {
        let p: VendorTaxProfile = serde_json::from_value(ev.payload)?;
        map.insert(p.vendor_id.clone(), p);
    }
    Ok(map.into_values().collect())
}

/// Records a direct vendor payment (check, ACH, cash, wire, credit card, or PayPal/Stripe PSE)
/// posting a balanced expense journal (`Dr expense_account / Cr paid_from_account`) and logging
/// the exact payment channel for IRS 1099-NEC / 1099-MISC aggregation. Idempotent by `payment_id`.
pub fn record_vendor_1099_payment(
    ws: &BooksWorkspace,
    req: RecordVendorPaymentRequest,
) -> ErpResult<VendorPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.payment.record")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        aggregate_id: Some(pid.to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        return Ok(serde_json::from_value(ev.payload)?);
    }

    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "vendor payment amount must be positive".into(),
        ));
    }

    let catalog = load_accounts_catalog(ws)?;
    let exp_acct = require_active_account(&catalog, &req.expense_account)?;
    let pay_acct = require_active_account(&catalog, &req.paid_from_account)?;

    let je_id = format!("VPAY-{pid}");
    let mut dims = DimensionTags::new()
        .with_custom("vendor_id", vid)
        .with_custom("payment_channel", format!("{:?}", req.payment_channel));
    if let Some(ref ent) = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        dims = dims.with_enterprise(*ent);
    }
    let memo = if req.memo.trim().is_empty() {
        format!("Vendor payment {} to {}", pid, vid)
    } else {
        req.memo.trim().to_string()
    };

    let posted_je_id = if let Some(existing_je) = find_existing_journal(ws, &je_id)? {
        existing_je.entry.id
    } else {
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("VPAY:{vid}:{pid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(exp_acct.code.clone(), amount, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(pay_acct.code.clone(), amount, ccy, memo.clone()),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        engine.post_journal(ws.store(), &actor, entry)?.entry.id
    };

    let rec = VendorPaymentRecord {
        payment_id: pid.to_string(),
        vendor_id: vid.to_string(),
        date: req.date,
        amount,
        payment_channel: req.payment_channel,
        expense_account: exp_acct.code,
        paid_from_account: pay_acct.code,
        journal_entry_id: posted_je_id,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_payment",
        pid,
        "books.vendor_payment_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

fn sanitize_1099_vendor_slug(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "payee".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Aggregates all unreversed vendor payments in `tax_year` across AP bill settlements, direct
/// 1099 vendor payments, check register disbursements, approved receipts, and quick-entry cash/ACH
/// journal disbursements, excluding credit card & PayPal/Stripe/Venmo/Square 1099-K payments
/// (IRC § 6050W) and excluding C-Corp / S-Corp entities unless attorney or medical/veterinary
/// services apply (IRC § 6045(f) / Form 1099-MISC Box 6).
pub fn compute_1099_summary(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<Form1099Summary> {
    let (summary, _) = collect_1099_summary_and_journals(ws, crate::types::calendar_year(tax_year)?)?;
    Ok(summary)
}

/// Returns the vendor summary for the requested dates and the set of journal entry IDs
/// counted across all sources so `07_1099_summary.csv` avoids emitting duplicate rows.
pub(crate) fn collect_1099_summary_and_journals(
    ws: &BooksWorkspace,
    dates: std::ops::RangeInclusive<NaiveDate>,
) -> ErpResult<(Form1099Summary, BTreeSet<String>)> {
    let tax_year = dates.end().year();
    let profiles = list_vendor_tax_profiles(ws)?;
    let profile_by_id: BTreeMap<String, VendorTaxProfile> = profiles
        .iter()
        .map(|p| (p.vendor_id.to_ascii_uppercase(), p.clone()))
        .collect();
    let profile_id_by_name: BTreeMap<String, String> = profiles
        .iter()
        .map(|p| (p.legal_name.trim().to_ascii_lowercase(), p.vendor_id.clone()))
        .collect();

    let catalog = load_accounts_catalog(ws)?;
    let is_ag_farm = crate::reports::is_ag_farm_workspace(ws, &catalog);

    // Build lookup of all posted journals and reversed journal IDs so voided/reversed entries are excluded
    // and we can inspect exact credited payment accounts and memos.
    let mut journals_by_id: BTreeMap<String, JournalEntry> = BTreeMap::new();
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let journal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        ..Default::default()
    })?;
    for ev in journal_events {
        match ev.event_type.as_str() {
            "journal.posted" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    journals_by_id.insert(je.id.clone(), je);
                }
            }
            "journal.reversed" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    if let Some(orig) = je.reverses_entry_id {
                        reversed_je_ids.insert(orig);
                    }
                }
            }
            _ => {}
        }
    }

    #[derive(Clone)]
    struct BillMeta1099 {
        vendor_id: String,
        vendor_name: String,
        expense_accounts: Vec<AccountCode>,
    }

    // Map `internal_bill_id` -> vendor & originating expense accounts from `books.bill_recorded`
    // and `ap.invoice_posted` (falling back to the posted bill journal's debit lines).
    let mut bill_meta: BTreeMap<String, BillMeta1099> = BTreeMap::new();
    let bill_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_bill".to_string()),
        event_type: Some("books.bill_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in bill_events {
        if let (Some(iid), Some(vid), Some(vname)) = (
            ev.payload.get("internal_bill_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_name").and_then(|v| v.as_str()),
        ) {
            let mut expense_accounts: Vec<AccountCode> = ev
                .payload
                .get("lines")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|line| {
                            line.get("account_code")
                                .or_else(|| line.get("account"))
                                .and_then(|c| c.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(AccountCode::from)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if expense_accounts.is_empty()
                && let Some(offset) = ev
                    .payload
                    .get("offset_account")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                expense_accounts.push(AccountCode::from(offset));
            }
            if expense_accounts.is_empty()
                && let Some(bill_je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                && let Some(bill_je) = journals_by_id.get(bill_je_id)
            {
                expense_accounts = bill_je
                    .lines
                    .iter()
                    .filter(|l| l.functional_debit > Decimal::ZERO)
                    .map(|l| l.account.clone())
                    .collect();
            }
            let meta = BillMeta1099 {
                vendor_id: vid.to_string(),
                vendor_name: vname.to_string(),
                expense_accounts,
            };
            bill_meta.insert(iid.to_string(), meta.clone());
            if let Some(bid) = ev.payload.get("bill_id").and_then(|v| v.as_str()) {
                bill_meta.entry(bid.to_string()).or_insert(meta);
            }
        }
    }
    let ap_inv_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.invoice_posted".to_string()),
        ..Default::default()
    })?;
    for ev in ap_inv_events {
        if let (Some(iid), Some(tid), Some(cname)) = (
            ev.payload.get("invoice_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_tax_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_name").and_then(|v| v.as_str()),
        ) {
            let je_debits = || -> Vec<AccountCode> {
                ev.payload
                    .get("journal_entry_id")
                    .and_then(|v| v.as_str())
                    .and_then(|je_id| journals_by_id.get(je_id))
                    .map(|je| {
                        je.lines
                            .iter()
                            .filter(|l| l.functional_debit > Decimal::ZERO)
                            .map(|l| l.account.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            bill_meta
                .entry(iid.to_string())
                .and_modify(|existing| {
                    if existing.expense_accounts.is_empty() {
                        existing.expense_accounts = je_debits();
                    }
                })
                .or_insert_with(|| BillMeta1099 {
                    vendor_id: tid.to_string(),
                    vendor_name: cname.to_string(),
                    expense_accounts: je_debits(),
                });
        }
    }

    #[derive(Default)]
    struct VendorTotals {
        reportable: Decimal,
        excluded_1099k: Decimal,
        payment_count: usize,
        hit_medical_account: bool,
        hit_non_medical_account: bool,
    }
    struct UnprofiledTotals {
        vendor_id: String,
        legal_name: String,
        form_1099_type: Form1099Type,
        reportable: Decimal,
        payment_count: usize,
    }
    let mut totals_by_vendor: BTreeMap<String, VendorTotals> = BTreeMap::new();
    let mut unprofiled_by_key: BTreeMap<String, UnprofiledTotals> = BTreeMap::new();
    let mut counted_je_ids: BTreeSet<String> = BTreeSet::new();

    let resolve_profile_key = |vendor_id: &str, vendor_name: &str| -> Option<String> {
        let up = vendor_id.trim().to_ascii_uppercase();
        if !up.is_empty() && profile_by_id.contains_key(&up) {
            return Some(up);
        }
        let low_name = vendor_name.trim().to_ascii_lowercase();
        if !low_name.is_empty()
            && let Some(vid) = profile_id_by_name.get(&low_name)
        {
            return Some(vid.to_ascii_uppercase());
        }
        None
    };

    let is_account_1099k_excluded = |acct_code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(acct_code) {
            matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::ProcessorClearing
            )
        } else {
            matches!(
                acct_code.as_str(),
                accounts::CREDIT_CARD | accounts::PROCESSOR_CLEARING
            )
        }
    };

    let is_cash_check_loc_settlement = |acct_code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(acct_code) {
            matches!(acct.role, AccountRole::Bank | AccountRole::OperatingLoc)
        } else {
            matches!(
                acct_code.as_str(),
                accounts::CASH | "1110" | accounts::OPERATING_LOC | "2510"
            )
        }
    };

    let is_1099_eligible_account = |code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(code) {
            if acct.role == AccountRole::Contractors1099 {
                return true;
            }
            let name_lc = acct.name.to_ascii_lowercase();
            let hint_lc = acct
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(code.as_str(), "6240" | "6250")
                && (is_ag_farm
                    || name_lc.contains("repair")
                    || name_lc.contains("maintenance")
                    || name_lc.contains("rent")
                    || hint_lc.contains("24a")
                    || hint_lc.contains("line 25"))
            {
                return true;
            }
        } else if matches!(code.as_str(), "6240" | "6250") {
            return true;
        }
        if is_ag_farm
            && bomcad_master::ag_farm_template_account(code.as_str()).and_then(|t| t.role)
                == Some("contractors_1099")
        {
            return true;
        }
        catalog.get(code).is_none() && code.as_str() == small_biz_accounts::CONTRACTORS_EXPENSE
    };

    let is_medical_1099_account = |code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(code) {
            let name_lc = acct.name.to_ascii_lowercase();
            let hint_lc = acct
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if name_lc.contains("software") || name_lc.contains("subscription") {
                return false;
            }
            if name_lc.contains("veterinary")
                || name_lc.contains("breeding & medicine")
                || name_lc.contains("medical")
                || name_lc.contains("health care")
                || hint_lc.contains("line 31")
                || hint_lc.contains("medical")
            {
                return true;
            }
        }
        is_ag_farm && code.as_str() == "6310"
    };

    let infer_form_1099_type = |code: &AccountCode| -> Form1099Type {
        if is_medical_1099_account(code) {
            return Form1099Type::MiscMedical;
        }
        let is_rent = matches!(code.as_str(), "6240" | "6245")
            || catalog.get(code).is_some_and(|a| {
                let name_lc = a.name.to_ascii_lowercase();
                a.tax_line_hint
                    .as_deref()
                    .is_some_and(|h| h.contains("24a") || h.contains("24b") || h.contains("Rent"))
                    || name_lc.contains("cash rent")
                    || name_lc.contains("equipment rent")
                    || (name_lc.contains("machinery") && name_lc.contains("rent"))
            });
        if is_rent {
            Form1099Type::MiscRent
        } else {
            Form1099Type::Nec
        }
    };

    // Source 1: Explicit 1099 direct vendor payments (`books.vendor_payment_recorded`).
    let vpay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in vpay_events {
        let rec: VendorPaymentRecord = serde_json::from_value(ev.payload)?;
        if !dates.contains(&rec.date) || reversed_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        let Some(pkey) = resolve_profile_key(&rec.vendor_id, "") else {
            continue;
        };
        if !counted_je_ids.insert(rec.journal_entry_id.clone()) {
            continue;
        }
        let excluded_1099k = rec.payment_channel.is_1099_k_excluded()
            || is_account_1099k_excluded(&rec.paid_from_account)
            || text_indicates_1099k_processor(&rec.memo);
        let entry = totals_by_vendor.entry(pkey).or_default();
        if is_medical_1099_account(&rec.expense_account) {
            entry.hit_medical_account = true;
        } else {
            entry.hit_non_medical_account = true;
        }
        if excluded_1099k {
            entry.excluded_1099k += rec.amount;
        } else {
            entry.reportable += rec.amount;
            entry.payment_count += 1;
        }
    }

    // Source 2: Canonical AP Bill Settlements (`ap.payment_posted`).
    // Deduplicates per `(journal_entry_id, invoice_id)` so multi-bill checks count each settled
    // bill, then records counted AP `journal_entry_id`s so check and direct-JE scans skip them.
    let ap_pay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.payment_posted".to_string()),
        ..Default::default()
    })?;
    let mut counted_ap_payments: BTreeSet<(String, String)> = BTreeSet::new();
    let mut ap_paid_je_ids: BTreeSet<String> = BTreeSet::new();
    for ev in ap_pay_events {
        let Some(inv_id) = ev.payload.get("invoice_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(date_str) = ev.payload.get("settlement_date").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(pay_date) = NaiveDate::parse_from_str(date_str, "%Y-%m-%d") else {
            continue;
        };
        if !dates.contains(&pay_date)
            || reversed_je_ids.contains(je_id)
            || counted_je_ids.contains(je_id)
        {
            continue;
        }
        let amt = ev
            .payload
            .get("cash_functional_amount")
            .or_else(|| ev.payload.get("amount"))
            .or_else(|| ev.payload.get("booked_functional_amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }
        if !counted_ap_payments.insert((je_id.to_string(), inv_id.to_string())) {
            continue;
        }

        // Inspect posted JE to see if paid from Credit Card / Processor Clearing or PayPal/Stripe ref.
        let excluded_1099k = if let Some(je) = journals_by_id.get(je_id) {
            let credited_is_card_or_pse = je
                .lines
                .iter()
                .filter(|l| l.credit > Decimal::ZERO)
                .any(|l| is_account_1099k_excluded(&l.account));
            let text_is_pse = text_indicates_1099k_processor(&je.reference)
                || je
                    .lines
                    .iter()
                    .any(|l| text_indicates_1099k_processor(&l.memo));
            credited_is_card_or_pse || text_is_pse
        } else {
            false
        };

        let meta = bill_meta.get(inv_id);
        let (vid, vname) = meta
            .map(|m| (m.vendor_id.as_str(), m.vendor_name.as_str()))
            .unwrap_or(("", ""));
        if let Some(pkey) = resolve_profile_key(vid, vname) {
            ap_paid_je_ids.insert(je_id.to_string());
            let entry = totals_by_vendor.entry(pkey).or_default();
            if let Some(m) = meta {
                let has_med = m
                    .expense_accounts
                    .iter()
                    .any(|c| is_medical_1099_account(c));
                let has_other_1099 = m
                    .expense_accounts
                    .iter()
                    .any(|c| is_1099_eligible_account(c) && !is_medical_1099_account(c));
                if has_med {
                    entry.hit_medical_account = true;
                }
                if has_other_1099 || (!has_med && !m.expense_accounts.is_empty()) {
                    entry.hit_non_medical_account = true;
                }
            }
            if excluded_1099k {
                entry.excluded_1099k += amt;
            } else {
                entry.reportable += amt;
                entry.payment_count += 1;
            }
        } else if !excluded_1099k {
            let matched_1099_acct = meta.and_then(|m| {
                m.expense_accounts
                    .iter()
                    .find(|c| is_medical_1099_account(c))
                    .or_else(|| m.expense_accounts.iter().find(|c| is_1099_eligible_account(c)))
            });
            if let Some(matched_acct) = matched_1099_acct {
                ap_paid_je_ids.insert(je_id.to_string());
                let payee_name = if !vname.trim().is_empty() {
                    vname.trim().to_string()
                } else if !vid.trim().is_empty() {
                    vid.trim().to_string()
                } else {
                    inv_id.to_string()
                };
                let resolved_vid = if !vid.trim().is_empty() {
                    vid.trim().to_string()
                } else {
                    format!("DIRECT-{}", sanitize_1099_vendor_slug(&payee_name))
                };
                let inferred_type = infer_form_1099_type(matched_acct);
                let ukey = format!("{}::{:?}", resolved_vid.to_ascii_uppercase(), inferred_type);
                let agg = unprofiled_by_key
                    .entry(ukey)
                    .or_insert_with(|| UnprofiledTotals {
                        vendor_id: resolved_vid,
                        legal_name: payee_name,
                        form_1099_type: inferred_type,
                        reportable: Decimal::ZERO,
                        payment_count: 0,
                    });
                agg.reportable += amt;
                agg.payment_count += 1;
            }
        }
    }
    counted_je_ids.extend(ap_paid_je_ids);

    // Source 3: Written Checks (`books_check` events, excluding voided checks).
    let check_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_check".to_string()),
        ..Default::default()
    })?;
    let mut voided_check_ids: BTreeSet<String> = BTreeSet::new();
    for ev in &check_events {
        if ev.event_type == "books.check_voided" {
            voided_check_ids.insert(ev.aggregate_id.clone());
        }
    }
    let mut check_payee_by_je: BTreeMap<String, (String, String)> = BTreeMap::new();
    for ev in check_events {
        if ev.event_type != "books.check_written" || voided_check_ids.contains(&ev.aggregate_id) {
            continue;
        }
        let je_id = ev
            .payload
            .get("journal_entry_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !je_id.is_empty() && reversed_je_ids.contains(je_id) {
            continue;
        }
        let pay_date = ev
            .payload
            .get("date")
            .and_then(|v| v.as_str())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| ev.occurred_at.date_naive());
        if !dates.contains(&pay_date) {
            continue;
        }
        let vid = ev
            .payload
            .get("payee_vendor_id")
            .or_else(|| ev.payload.get("vendor_id"))
            .or_else(|| ev.payload.get("payee_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let vname = ev
            .payload
            .get("payee_name")
            .or_else(|| ev.payload.get("payee"))
            .or_else(|| ev.payload.get("vendor_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !je_id.is_empty() {
            check_payee_by_je.insert(je_id.to_string(), (vid.to_string(), vname.to_string()));
        }
        let Some(pkey) = resolve_profile_key(vid, vname) else {
            continue;
        };
        if !je_id.is_empty() && !counted_je_ids.insert(je_id.to_string()) {
            continue;
        }
        let amt = ev
            .payload
            .get("amount")
            .or_else(|| ev.payload.get("total_amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }
        let entry = totals_by_vendor.entry(pkey).or_default();
        if let Some(je) = journals_by_id.get(je_id) {
            for l in je.lines.iter().filter(|l| l.functional_debit > Decimal::ZERO) {
                if is_medical_1099_account(&l.account) {
                    entry.hit_medical_account = true;
                } else {
                    entry.hit_non_medical_account = true;
                }
            }
        }
        entry.reportable += amt;
        entry.payment_count += 1;
    }

    // Source 4: Approved receipts (`books.receipt_approved`) matching a tracked vendor profile.
    // Sums only cash/bank/LOC settlement credits, excluding patronage credits (4130), unpaid AP (2100),
    // and IRC § 6050W credit-card/PSE payments.
    let mut rcpt_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_receipt_doc".to_string()),
        event_type: Some("books.receipt_approved".to_string()),
        ..Default::default()
    })?;
    rcpt_events.sort_by_key(|ev| ev.seq);
    let mut receipt_approved_vendor_by_je: BTreeMap<String, String> = BTreeMap::new();
    let mut receipt_extracted_vendor_by_je: BTreeMap<String, String> = BTreeMap::new();
    for ev in rcpt_events {
        let Some(je_id) = ev.payload.get("linked_journal_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if reversed_je_ids.contains(je_id) {
            continue;
        }
        let Some(je) = journals_by_id.get(je_id) else {
            continue;
        };
        if !dates.contains(&je.posting_date) {
            continue;
        }
        let approved_vendor = ev
            .payload
            .get("approved_vendor")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let je_dim_vendor = je.lines.iter().find_map(|jl| {
            jl.dimensions.as_ref().and_then(|d| {
                d.custom
                    .get("vendor_name")
                    .or_else(|| d.custom.get("payee"))
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        });
        let extracted_vendor = ev
            .payload
            .get("extracted")
            .and_then(|e| e.get("vendor"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(av) = approved_vendor {
            receipt_approved_vendor_by_je.insert(je_id.to_string(), av.to_string());
        }
        if let Some(ev_name) = extracted_vendor {
            receipt_extracted_vendor_by_je.insert(je_id.to_string(), ev_name.to_string());
        }
        let resolved_vendor = approved_vendor
            .or(je_dim_vendor)
            .or(extracted_vendor)
            .unwrap_or("");
        let Some(pkey) = resolve_profile_key("", resolved_vendor) else {
            continue;
        };
        if counted_je_ids.contains(je_id) {
            continue;
        }
        let je_is_pse_ref = text_indicates_1099k_processor(&je.reference);
        let mut cash_settlement_amt = Decimal::ZERO;
        let mut card_pse_amt = Decimal::ZERO;
        for l in je.lines.iter().filter(|l| l.functional_credit > Decimal::ZERO) {
            let line_is_pse = je_is_pse_ref || text_indicates_1099k_processor(&l.memo);
            if is_account_1099k_excluded(&l.account) {
                card_pse_amt += l.functional_credit;
            } else if is_cash_check_loc_settlement(&l.account) {
                if line_is_pse {
                    card_pse_amt += l.functional_credit;
                } else {
                    cash_settlement_amt += l.functional_credit;
                }
            }
        }
        if cash_settlement_amt <= Decimal::ZERO && card_pse_amt <= Decimal::ZERO {
            continue;
        }
        counted_je_ids.insert(je_id.to_string());
        let entry = totals_by_vendor.entry(pkey).or_default();
        for l in je.lines.iter().filter(|l| l.functional_debit > Decimal::ZERO) {
            if is_medical_1099_account(&l.account) {
                entry.hit_medical_account = true;
            } else {
                entry.hit_non_medical_account = true;
            }
        }
        if card_pse_amt > Decimal::ZERO {
            entry.excluded_1099k += card_pse_amt;
        }
        if cash_settlement_amt > Decimal::ZERO {
            entry.reportable += cash_settlement_amt;
            entry.payment_count += 1;
        }
    }

    // Source 5: Quick-Entry / direct cash, check, ACH, EFT, and Operating LOC journal payments
    // hitting 1099-eligible expense accounts (including unprofiled payees flagged for missing W-9).
    for je in journals_by_id.values() {
        if !dates.contains(&je.posting_date)
            || je.reverses_entry_id.is_some()
            || reversed_je_ids.contains(&je.id)
            || counted_je_ids.contains(&je.id)
            || je.id.starts_with("AP-PAY-")
            || je.id.starts_with("OPEN-")
            || je.id.starts_with("JE-OPEN-")
            || je.reference.starts_with("OPEN:")
            || je.reference.starts_with("OPEN-")
        {
            continue;
        }
        let je_is_pse_ref = text_indicates_1099k_processor(&je.reference);
        let mut cash_settled_total = Decimal::ZERO;
        let mut card_pse_total = Decimal::ZERO;
        for l in je.lines.iter().filter(|l| l.functional_credit > Decimal::ZERO) {
            let line_is_pse = je_is_pse_ref || text_indicates_1099k_processor(&l.memo);
            if is_account_1099k_excluded(&l.account) {
                card_pse_total += l.functional_credit;
            } else if is_cash_check_loc_settlement(&l.account) {
                if line_is_pse {
                    card_pse_total += l.functional_credit;
                } else {
                    cash_settled_total += l.functional_credit;
                }
            }
        }
        if cash_settled_total <= Decimal::ZERO && card_pse_total <= Decimal::ZERO {
            continue;
        }
        let eligible_debits: Vec<&JournalLine> = je
            .lines
            .iter()
            .filter(|l| is_1099_eligible_account(&l.account) && l.functional_debit > Decimal::ZERO)
            .collect();
        if eligible_debits.is_empty() {
            continue;
        }

        let mut remaining_cash = cash_settled_total;
        let mut remaining_card = card_pse_total;
        for l in eligible_debits {
            let dim_vid = l
                .dimensions
                .as_ref()
                .and_then(|d| {
                    d.custom
                        .get("vendor_id")
                        .or_else(|| d.custom.get("payee_vendor_id"))
                        .map(String::as_str)
                })
                .unwrap_or("");
            let dim_name = l
                .dimensions
                .as_ref()
                .and_then(|d| {
                    d.custom
                        .get("vendor_name")
                        .or_else(|| d.custom.get("payee"))
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| {
                    je.lines.iter().find_map(|jl| {
                        jl.dimensions.as_ref().and_then(|d| {
                            d.custom
                                .get("vendor_name")
                                .or_else(|| d.custom.get("payee"))
                                .map(String::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                    })
                })
                .unwrap_or("");
            let (chk_vid, chk_name) = check_payee_by_je
                .get(&je.id)
                .map(|(v, n)| (v.as_str(), n.as_str()))
                .unwrap_or(("", ""));
            let rcpt_approved_name = receipt_approved_vendor_by_je
                .get(&je.id)
                .map(String::as_str)
                .unwrap_or("");
            let rcpt_extracted_name = receipt_extracted_vendor_by_je
                .get(&je.id)
                .map(String::as_str)
                .unwrap_or("");

            let raw_vid = if !dim_vid.trim().is_empty() {
                dim_vid.trim()
            } else {
                chk_vid.trim()
            };
            let raw_name = if !rcpt_approved_name.trim().is_empty() {
                rcpt_approved_name.trim()
            } else if !dim_name.trim().is_empty() {
                dim_name.trim()
            } else if !chk_name.trim().is_empty() {
                chk_name.trim()
            } else if !rcpt_extracted_name.trim().is_empty() {
                rcpt_extracted_name.trim()
            } else if !je.reference.trim().is_empty()
                && !je.reference.trim().starts_with("RCPT-")
            {
                je.reference.trim()
            } else if !l.memo.trim().is_empty() {
                l.memo.trim()
            } else {
                je.reference.trim()
            };

            let line_cash = l.functional_debit.min(remaining_cash);
            remaining_cash -= line_cash;
            let line_card = (l.functional_debit - line_cash).min(remaining_card);
            remaining_card -= line_card;

            if let Some(pkey) = resolve_profile_key(raw_vid, raw_name) {
                counted_je_ids.insert(je.id.clone());
                let entry = totals_by_vendor.entry(pkey).or_default();
                if is_medical_1099_account(&l.account) {
                    entry.hit_medical_account = true;
                } else {
                    entry.hit_non_medical_account = true;
                }
                if line_cash > Decimal::ZERO {
                    entry.reportable += line_cash;
                    entry.payment_count += 1;
                }
                if line_card > Decimal::ZERO {
                    entry.excluded_1099k += line_card;
                }
            } else if line_cash > Decimal::ZERO {
                counted_je_ids.insert(je.id.clone());
                let payee_name = if !raw_name.is_empty() {
                    raw_name.to_string()
                } else if !raw_vid.is_empty() {
                    raw_vid.to_string()
                } else {
                    je.id.clone()
                };
                let vid = if !raw_vid.is_empty() {
                    raw_vid.to_string()
                } else {
                    format!("DIRECT-{}", sanitize_1099_vendor_slug(&payee_name))
                };
                let inferred_type = infer_form_1099_type(&l.account);
                let ukey = format!("{}::{:?}", vid.to_ascii_uppercase(), inferred_type);
                let agg = unprofiled_by_key
                    .entry(ukey)
                    .or_insert_with(|| UnprofiledTotals {
                        vendor_id: vid,
                        legal_name: payee_name,
                        form_1099_type: inferred_type,
                        reportable: Decimal::ZERO,
                        payment_count: 0,
                    });
                agg.reportable += line_cash;
                agg.payment_count += 1;
            }
        }
    }

    let threshold = form_1099_threshold(tax_year);
    let ccy = ws.currency();
    let mut nec_vendors = Vec::new();
    let mut misc_rent_vendors = Vec::new();
    let mut misc_medical_vendors = Vec::new();
    let mut below_threshold_vendors = Vec::new();
    let mut excluded_corporate_vendors = Vec::new();
    let mut total_1099_nec = Decimal::ZERO;
    let mut total_1099_misc_rent = Decimal::ZERO;
    let mut total_1099_misc_medical = Decimal::ZERO;
    let mut excluded_card_1099k_total = Decimal::ZERO;
    let mut missing_w9_vendor_ids: Vec<String> = Vec::new();

    for profile in profiles {
        let pkey = profile.vendor_id.to_ascii_uppercase();
        let agg = totals_by_vendor.remove(&pkey).unwrap_or_default();
        let reportable_amt = round_ccy(agg.reportable, ccy);
        let excluded_1099k = round_ccy(agg.excluded_1099k, ccy);
        excluded_card_1099k_total += excluded_1099k;

        if reportable_amt.is_zero() && excluded_1099k.is_zero() {
            continue;
        }

        let effective_form_type = if agg.hit_medical_account && !agg.hit_non_medical_account {
            Form1099Type::MiscMedical
        } else {
            profile.form_1099_type
        };
        let is_attorney_or_medical =
            profile.is_attorney_or_medical || effective_form_type == Form1099Type::MiscMedical;
        let corp_exempt =
            profile.entity_type.is_corporate_exempt_default() && !is_attorney_or_medical;
        let meets_threshold = reportable_amt >= threshold;
        let is_reportable = profile.track_1099 && !corp_exempt && meets_threshold;
        let missing_w9 = !profile.w9_on_file;

        let exclusion_reason = if !profile.track_1099 {
            Some("Vendor profile has track_1099 = false".to_string())
        } else if corp_exempt {
            Some(format!(
                "Exempt corporate entity ({:?}; non-attorney/non-medical per IRC § 6041)",
                profile.entity_type
            ))
        } else if !meets_threshold {
            if excluded_1099k > Decimal::ZERO {
                Some(format!(
                    "Cash/check/ACH reportable total ({reportable_amt}) is below ${threshold:.2} threshold (${excluded_1099k} paid via credit card/PSE excluded under Form 1099-K / IRC § 6050W)"
                ))
            } else {
                Some(format!(
                    "Reportable total ({reportable_amt}) is below ${threshold:.2} IRS threshold for tax year {tax_year}"
                ))
            }
        } else {
            None
        };

        let line = Vendor1099Line {
            vendor_id: profile.vendor_id,
            legal_name: profile.legal_name,
            tin_or_ein: profile.tin_or_ein,
            entity_type: profile.entity_type,
            form_1099_type: effective_form_type,
            box_label: effective_form_type.box_label().to_string(),
            is_attorney_or_medical,
            w9_on_file: profile.w9_on_file,
            missing_w9,
            reportable_amount: reportable_amt,
            excluded_card_or_pse_amount: excluded_1099k,
            payment_count: agg.payment_count,
            meets_threshold,
            reportable: is_reportable,
            exclusion_reason,
        };

        if corp_exempt {
            excluded_corporate_vendors.push(line);
        } else if is_reportable {
            if line.missing_w9 {
                missing_w9_vendor_ids.push(line.vendor_id.clone());
            }
            match line.form_1099_type {
                Form1099Type::Nec => {
                    total_1099_nec += line.reportable_amount;
                    nec_vendors.push(line);
                }
                Form1099Type::MiscRent => {
                    total_1099_misc_rent += line.reportable_amount;
                    misc_rent_vendors.push(line);
                }
                Form1099Type::MiscMedical => {
                    total_1099_misc_medical += line.reportable_amount;
                    misc_medical_vendors.push(line);
                }
            }
        } else if profile.track_1099 {
            below_threshold_vendors.push(line);
        }
    }

    for agg in unprofiled_by_key.into_values() {
        let reportable_amt = round_ccy(agg.reportable, ccy);
        if reportable_amt.is_zero() {
            continue;
        }
        let meets_threshold = reportable_amt >= threshold;
        let is_attorney_or_medical = agg.form_1099_type == Form1099Type::MiscMedical;
        let exclusion_reason = if !meets_threshold {
            Some(format!(
                "Reportable total ({reportable_amt}) is below ${threshold:.2} IRS threshold for tax year {tax_year}"
            ))
        } else {
            None
        };
        let line = Vendor1099Line {
            vendor_id: agg.vendor_id,
            legal_name: agg.legal_name,
            tin_or_ein: String::new(),
            entity_type: VendorEntityType::Individual,
            form_1099_type: agg.form_1099_type,
            box_label: agg.form_1099_type.box_label().to_string(),
            is_attorney_or_medical,
            w9_on_file: false,
            missing_w9: true,
            reportable_amount: reportable_amt,
            excluded_card_or_pse_amount: Decimal::ZERO,
            payment_count: agg.payment_count,
            meets_threshold,
            reportable: meets_threshold,
            exclusion_reason,
        };
        if meets_threshold {
            missing_w9_vendor_ids.push(line.vendor_id.clone());
            match line.form_1099_type {
                Form1099Type::Nec => {
                    total_1099_nec += line.reportable_amount;
                    nec_vendors.push(line);
                }
                Form1099Type::MiscRent => {
                    total_1099_misc_rent += line.reportable_amount;
                    misc_rent_vendors.push(line);
                }
                Form1099Type::MiscMedical => {
                    total_1099_misc_medical += line.reportable_amount;
                    misc_medical_vendors.push(line);
                }
            }
        } else {
            below_threshold_vendors.push(line);
        }
    }

    Ok((
        Form1099Summary {
            tax_year,
            reporting_threshold: threshold,
            nec_vendors,
            misc_rent_vendors,
            misc_medical_vendors,
            below_threshold_vendors,
            excluded_corporate_vendors,
            total_1099_nec: round_ccy(total_1099_nec, ccy),
            total_1099_misc_rent: round_ccy(total_1099_misc_rent, ccy),
            total_1099_misc_medical: round_ccy(total_1099_misc_medical, ccy),
            excluded_card_1099k_total: round_ccy(excluded_card_1099k_total, ccy),
            missing_w9_vendor_ids,
            compliance_note: format!(
                "IRS 1099-NEC / 1099-MISC Box 1 (Rent) / 1099-MISC Box 6 (Medical & Veterinary) summary (${threshold:.2} threshold for tax year {tax_year}): includes cash, check, ACH, and wire payments; excludes credit card and third-party network (PayPal/Stripe/Venmo/Square) payments reported on Form 1099-K per IRC § 6050W; excludes C-Corp/S-Corp payees except attorney and medical/veterinary services per IRC § 6045(f)."
            ),
        },
        counted_je_ids,
    ))
}

/// Single recipient row formatted for IRS IRIS CSV bulk upload (1099-NEC / 1099-MISC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Iris1099Row {
    pub tax_year: i32,
    pub form_type: String,
    pub recipient_vendor_id: String,
    pub recipient_legal_name: String,
    pub recipient_tin: String,
    pub recipient_address: String,
    pub box_1_amount: String,
    #[serde(default)]
    pub box_6_amount: String,
    pub w9_on_file: bool,
}

/// IRS IRIS 1099-NEC / 1099-MISC CSV bulk-filing export package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099IrisExport {
    pub tax_year: i32,
    pub payer_legal_name: String,
    pub payer_tin: String,
    pub nec_count: usize,
    pub misc_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_1099_misc_medical: Decimal,
    pub missing_w9_vendor_ids: Vec<String>,
    pub rows: Vec<Iris1099Row>,
    pub csv_content: String,
}

/// Builds an IRS IRIS bulk CSV export payload for all reportable 1099-NEC & 1099-MISC vendors.
pub fn build_1099_iris_export(
    ws: &BooksWorkspace,
    tax_year: i32,
) -> ErpResult<Form1099IrisExport> {
    let summary = compute_1099_summary(ws, tax_year)?;
    let profiles = list_vendor_tax_profiles(ws)?;
    let addr_by_id: BTreeMap<String, String> = profiles
        .into_iter()
        .map(|p| (p.vendor_id, p.address.unwrap_or_default()))
        .collect();

    let payer_name = ws.meta().legal_name.clone();
    let payer_tin = ws.meta().tax_id.clone().unwrap_or_default();

    let mut rows = Vec::new();
    let mut missing_w9 = Vec::new();
    let mut csv = String::from(
        "TaxYear,FormType,PayerName,PayerTIN,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n",
    );

    let esc = |s: &str| -> String {
        if s.contains(',') || s.contains('"') || s.contains('\n') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };

    for (form_code, is_box_6, list) in [
        ("1099-NEC", false, &summary.nec_vendors),
        ("1099-MISC", false, &summary.misc_rent_vendors),
        ("1099-MISC Box 6", true, &summary.misc_medical_vendors),
    ] {
        for v in list {
            if !v.w9_on_file {
                missing_w9.push(v.vendor_id.clone());
            }
            let addr = addr_by_id.get(&v.vendor_id).cloned().unwrap_or_default();
            let amt_str = format!("{:.2}", v.reportable_amount);
            let (box_1_amount, box_6_amount) = if is_box_6 {
                (String::new(), amt_str)
            } else {
                (amt_str, String::new())
            };
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{}\n",
                tax_year,
                form_code,
                esc(&payer_name),
                esc(&payer_tin),
                esc(&v.vendor_id),
                esc(&v.legal_name),
                esc(&v.tin_or_ein),
                esc(&addr),
                box_1_amount,
                box_6_amount,
                v.w9_on_file
            ));
            rows.push(Iris1099Row {
                tax_year,
                form_type: form_code.to_string(),
                recipient_vendor_id: v.vendor_id.clone(),
                recipient_legal_name: v.legal_name.clone(),
                recipient_tin: v.tin_or_ein.clone(),
                recipient_address: addr,
                box_1_amount,
                box_6_amount,
                w9_on_file: v.w9_on_file,
            });
        }
    }

    Ok(Form1099IrisExport {
        tax_year,
        payer_legal_name: payer_name,
        payer_tin,
        nec_count: summary.nec_vendors.len(),
        misc_count: summary.misc_rent_vendors.len() + summary.misc_medical_vendors.len(),
        total_1099_nec: summary.total_1099_nec,
        total_1099_misc_rent: summary.total_1099_misc_rent,
        total_1099_misc_medical: summary.total_1099_misc_medical,
        missing_w9_vendor_ids: missing_w9,
        rows,
        csv_content: csv,
    })
}

fn text_indicates_1099k_processor(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("paypal")
        || low.contains("stripe")
        || low.contains("venmo")
        || low.contains("square")
        || low.contains("credit card")
        || low.contains("credit_card")
        || low.contains("1099-k")
}

fn full_months_between(start: NaiveDate, end: NaiveDate) -> i32 {
    if end < start {
        return 0;
    }
    let mut months = (end.year() - start.year()) * 12 + (end.month() as i32 - start.month() as i32);
    if end.day() < start.day() {
        months -= 1;
    }
    months.max(0)
}

fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
    let total = (date.year() as i64 * 12 + (date.month() as i64 - 1)) + months as i64;
    let year = (total / 12) as i32;
    let month = (total % 12) as u32 + 1;
    let max_day = days_in_month(year, month);
    NaiveDate::from_ymd_opt(year, month, date.day().min(max_day))
        .expect("valid calendar date")
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("valid month start");
    next.pred_opt().expect("valid prev day").day()
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use tempfile::TempDir;

    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::purchasing::{
        PayBillRequest, RecordBillRequest, pay_vendor_bill, record_vendor_bill,
    };
    use crate::vault::CreateCompanyRequest;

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

    fn new_vault() -> (TempDir, BooksWorkspace) {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("assets-loans-vault"),
            CreateCompanyRequest {
                company_code: "VOSS01".into(),
                legal_name: "Voss Grain & Cattle LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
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

    #[test]
    fn macrs_tables_sum_to_exact_100_percent() {
        for table in [
            MACRS_3_HY,
            MACRS_5_HY,
            MACRS_7_HY,
            MACRS_10_HY,
            MACRS_15_HY,
            MACRS_20_HY,
        ] {
            let sum: Decimal = table.iter().map(|s| dec(s)).sum();
            assert_eq!(sum, Decimal::ONE, "MACRS HY table must sum to exactly 1.0");
        }
        for mq_group in [
            MACRS_3_MQ,
            MACRS_5_MQ,
            MACRS_7_MQ,
            MACRS_10_MQ,
            MACRS_15_MQ,
            MACRS_20_MQ,
        ] {
            for table in mq_group {
                let sum: Decimal = table.iter().map(|s| dec(s)).sum();
                assert_eq!(sum, Decimal::ONE, "MACRS MQ table must sum to exactly 1.0");
            }
        }
    }

    #[test]
    fn fixed_assets_macrs7_combine_tradein_sec1245_and_raised_vs_purchased_breeding_cattle() {
        let (_tmp, ws) = new_vault();

        // 1. John Deere Combine: $300,000, 7-yr MACRS placed in service 2024-03-15
        let combine = register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "COMBINE-S780".into(),
                name: "John Deere S780 Combine".into(),
                category: "farm_machinery".into(),
                in_service_date: d(2024, 3, 15),
                cost_basis: dec("300000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("grain".into()),
                serial_or_vin: Some("1H0S780S001".into()),
                notes: "Primary harvest combine".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(combine.cost_basis, dec("300000.00"));

        // 2. Raised Breeding Cows: $0.00 tax basis, non-depreciable, held > 24 months
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "COWS-RAISED-2023".into(),
                name: "Raised Angus Breeding Cows (12 head)".into(),
                category: "livestock".into(),
                in_service_date: d(2023, 4, 1),
                cost_basis: Decimal::ZERO,
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::RaisedBreeding,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: Some("cattle".into()),
                serial_or_vin: None,
                notes: "Home-raised cow-calf replacements".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. Purchased Breeding Bull: $10,000, 5-yr MACRS
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "BULL-PURCH-2024".into(),
                name: "Registered Angus Herd Bull".into(),
                category: "livestock".into(),
                in_service_date: d(2024, 2, 1),
                cost_basis: dec("10000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("cattle".into()),
                serial_or_vin: None,
                notes: "Purchased breeding bull".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Post TY2024 depreciation: Combine 14.29% ($42,870) + Bull 20.00% ($2,000) + Raised Cows ($0) = $44,870
        let run24 = post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: "TY2024".into(),
                tax_year: 2024,
                posting_date: d(2024, 12, 31),
                asset_ids: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(run24.total_depreciation, dec("44870.00"));
        assert_eq!(run24.lines.len(), 2); // RaisedBreeding skipped ($0)

        // Post TY2025 depreciation: Combine 24.49% ($73,470) + Bull 32.00% ($3,200) = $76,670
        let run25 = post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: "TY2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(run25.total_depreciation, dec("76670.00"));

        // Trade in Combine in 2026 for $220,000!
        // Adjusted basis = 300,000 - (42,870 + 73,470) = 183,660. Gain = 220,000 - 183,660 = 36,340 (all Sec 1245 recapture!)
        let combine_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-COMBINE-2026".into(),
                asset_id: "COMBINE-S780".into(),
                disposal_date: d(2026, 8, 15),
                sale_proceeds: dec("220000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1500".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                notes: "Trade-in allowance toward S790".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(combine_disp.adjusted_basis, dec("183660.00"));
        assert_eq!(combine_disp.total_gain_loss, dec("36340.00"));
        assert_eq!(combine_disp.section_1245_recapture, dec("36340.00"));
        assert_eq!(combine_disp.section_1231_gain_loss, Decimal::ZERO);

        // Sell Raised Breeding Cows in 2026 (> 24 months held) for $18,000 -> 100% Form 4797 Part I Sec 1231 Capital Gain!
        let raised_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-COWS-2026".into(),
                asset_id: "COWS-RAISED-2023".into(),
                disposal_date: d(2026, 6, 1),
                sale_proceeds: dec("18000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: "Cull raised breeding cows".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(raised_disp.adjusted_basis, Decimal::ZERO);
        assert_eq!(raised_disp.section_1245_recapture, Decimal::ZERO);
        assert_eq!(raised_disp.section_1231_gain_loss, dec("18000.00"));
        assert!(raised_disp.is_long_term_1231);

        // Sell Purchased Bull in 2026 (> 24 months held) for $11,500 (above original $10,000 cost!)
        // Accum depr = $5,200 -> Adj basis = $4,800 -> Total gain = $6,700 -> $5,200 Sec 1245 recapture + $1,500 Sec 1231 cap gain!
        let bull_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-BULL-2026".into(),
                asset_id: "BULL-PURCH-2024".into(),
                disposal_date: d(2026, 5, 1),
                sale_proceeds: dec("11500.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: "Sold herd bull".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(bull_disp.total_gain_loss, dec("6700.00"));
        assert_eq!(bull_disp.section_1245_recapture, dec("5200.00"));
        assert_eq!(bull_disp.section_1231_gain_loss, dec("1500.00"));

        let sched26 = fixed_asset_schedule(&ws, 2026).unwrap();
        assert_eq!(sched26.form_4797_disposals.len(), 3);
        assert_eq!(sched26.total_section_1245_recapture, dec("41540.00"));
        assert_eq!(sched26.total_section_1231_gain_loss, dec("19500.00"));

        // Verify Trial Balance is balanced to the penny!
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
    }

    #[test]
    fn operating_loc_draw_and_term_loan_amortization_and_split_payment() {
        let (_tmp, ws) = new_vault();

        // 1. Register Operating LOC ($250k limit, $0 initial draw) -> 2310
        let loc = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOC-2026".into(),
                loan_kind: LoanKind::OperatingLoc,
                lender_name: "First Bank of Nebraska".into(),
                liability_account: None,
                original_principal: Decimal::ZERO,
                credit_limit: Some(dec("250000.00")),
                apr_percent: dec("8.00"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2027, 1, 15),
                payment_frequency: PaymentFrequency::Monthly,
                term_periods: None,
                proceeds_account: None,
                enterprise_tag: Some("grain".into()),
                is_mortgage: None,
                notes: "Spring planting operating line".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(loc.liability_account, AccountCode::from("2310"));

        // Draw $60,000 onto 1100 Checking (tagged as financing!)
        let draw = record_loan_draw(
            &ws,
            RecordLoanDrawRequest {
                draw_id: "DRAW-01".into(),
                loan_id: "LOC-2026".into(),
                date: d(2026, 3, 1),
                amount: dec("60000.00"),
                deposit_account: "1100".into(),
                memo: "Seed & fertilizer draw".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(draw.resulting_principal_balance, dec("60000.00"));

        // Verify draw JE carries financing DimensionTags
        let draw_je = find_existing_journal(&ws, &draw.journal_entry_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            draw_je.entry.lines[0]
                .dimensions
                .as_ref()
                .and_then(|d| d.class.as_deref()),
            Some("financing")
        );

        // 2. Register Term Loan ($120,000, 6.00% APR, 5 years = 60 monthly payments) -> 2500
        let term = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "TERM-CNC-01".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Equipment Finance Corp".into(),
                liability_account: None,
                original_principal: dec("120000.00"),
                credit_limit: None,
                apr_percent: dec("6.00"),
                origination_date: d(2026, 1, 1),
                maturity_date: d(2031, 1, 1),
                payment_frequency: PaymentFrequency::Monthly,
                term_periods: Some(60),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "CNC 5-axis mill loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let sched = amortization_schedule(&term).unwrap();
        assert_eq!(sched.len(), 60);
        assert_eq!(sched[0].interest_amount, dec("600.00")); // 120,000 * 6% / 12
        assert_eq!(sched[59].ending_balance, Decimal::ZERO);
        let sum_princ: Decimal = sched.iter().map(|r| r.principal_amount).sum();
        assert_eq!(sum_princ, dec("120000.00"));

        // Auto-split first payment ($2,319.94 -> $600.00 interest + $1,719.94 principal)
        let pmt = record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: "PMT-01".into(),
                loan_id: "TERM-CNC-01".into(),
                date: d(2026, 2, 1),
                total_payment: Some(sched[0].scheduled_payment),
                principal_amount: None,
                interest_amount: None,
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: "Payment #1".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(pmt.interest_amount, dec("600.00"));
        assert_eq!(pmt.principal_amount, sched[0].principal_amount);
        assert_eq!(pmt.remaining_principal_balance, sched[0].ending_balance);

        // Verify Trial Balance & 6550 Interest Expense!
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(
            tb.account_debit_minus_credit(accounts::INTEREST_EXPENSE),
            dec("600.00")
        );
    }

    #[test]
    fn form_1099_nec_and_misc_rent_exclude_cards_and_corporations() {
        let (_tmp, ws) = new_vault();

        // 1. Landlord Merle Novak ($38,000 cash rent -> 1099-MISC Box 1!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-NOVAK".into(),
                legal_name: "Merle Novak".into(),
                tin_or_ein: "XXX-XX-4411".into(),
                entity_type: VendorEntityType::Individual,
                track_1099: true,
                form_1099_type: Form1099Type::MiscRent,
                is_attorney_or_medical: false,
                address: Some("RR 2, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Custom Harvester LLC ($8,500 ACH + $1,200 Credit Card -> $8,500 on 1099-NEC, $1,200 excluded!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-HARVEST".into(),
                legal_name: "Platte Valley Custom Harvesting LLC".into(),
                tin_or_ein: "47-2233445".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. C-Corp Supplier ($12,000 check -> EXCLUDED corporate entity!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-AGCORP".into(),
                legal_name: "Midwest Ag Supply Inc.".into(),
                tin_or_ein: "47-9988771".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Attorney S-Corp ($2,500 check -> INCLUDED despite S-Corp per IRC § 6045(f)!)
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-LAW".into(),
                legal_name: "Keller Ag Law PC".into(),
                tin_or_ein: "47-6655443".into(),
                entity_type: VendorEntityType::SCorp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: true,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 5. Freelancer paid $450 check (below $600) + $900 PayPal (excluded 1099-K) -> NOT reportable!
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-FREELANCE".into(),
                legal_name: "Sam Rivera".into(),
                tin_or_ein: "XXX-XX-9012".into(),
                entity_type: VendorEntityType::SoleProp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay Merle Novak $38,000 via AP bill + Bank Checking
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "RENT-2026".into(),
                date: d(2026, 3, 1),
                due_date: Some(d(2026, 3, 15)),
                vendor_id: "V-NOVAK".into(),
                vendor_name: "Merle Novak".into(),
                printed_reference: "LEASE-2026".into(),
                receipt_id: None,
                offset_account: Some("6300".into()),
                description: "Cash rent 160 acres Saunders County".into(),
                amount: dec("38000.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-NOVAK-1".into(),
                bill_id: "RENT-2026".into(),
                vendor_id: Some("V-NOVAK".into()),
                date: d(2026, 3, 10),
                amount: dec("38000.00"),
                pay_from_account: "1100".into(),
                reference: "CHECK #1045".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay Custom Harvester: $8,500 ACH + $1,200 Business Credit Card (2050)
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "HARV-2026".into(),
                date: d(2026, 10, 20),
                due_date: Some(d(2026, 11, 20)),
                vendor_id: "V-HARVEST".into(),
                vendor_name: "Platte Valley Custom Harvesting LLC".into(),
                printed_reference: "INV-882".into(),
                receipt_id: None,
                offset_account: Some("6360".into()),
                description: "Custom combining".into(),
                amount: dec("9700.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-HARV-ACH".into(),
                bill_id: "HARV-2026".into(),
                vendor_id: Some("V-HARVEST".into()),
                date: d(2026, 10, 25),
                amount: dec("8500.00"),
                pay_from_account: "1100".into(),
                reference: "ACH-882".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-HARV-CC".into(),
                bill_id: "HARV-2026".into(),
                vendor_id: Some("V-HARVEST".into()),
                date: d(2026, 10, 26),
                amount: dec("1200.00"),
                pay_from_account: "2050".into(),
                reference: "VISA-882".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay C-Corp $12,000 check, Attorney S-Corp $2,500 check, Freelancer $450 check + $900 PayPal
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-CORP".into(),
                vendor_id: "V-AGCORP".into(),
                date: d(2026, 5, 1),
                amount: dec("12000.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6320".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Parts & supplies".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-LAW".into(),
                vendor_id: "V-LAW".into(),
                date: d(2026, 6, 10),
                amount: dec("2500.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Land lease legal review".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-FREE-CHK".into(),
                vendor_id: "V-FREELANCE".into(),
                date: d(2026, 7, 1),
                amount: dec("450.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Drone field photography".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-FREE-PP".into(),
                vendor_id: "V-FREELANCE".into(),
                date: d(2026, 7, 15),
                amount: dec("900.00"),
                payment_channel: PaymentChannel::ThirdPartyNetwork,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "PayPal invoice #99".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();

        // 1099-MISC Box 1 Rent: Merle Novak $38,000!
        assert_eq!(summary.misc_rent_vendors.len(), 1);
        assert_eq!(summary.misc_rent_vendors[0].vendor_id, "V-NOVAK");
        assert_eq!(summary.misc_rent_vendors[0].reportable_amount, dec("38000.00"));
        assert_eq!(summary.total_1099_misc_rent, dec("38000.00"));

        // 1099-NEC Box 1: Platte Valley ($8,500, $1,200 CC excluded!) + Keller Law S-Corp ($2,500) = $11,000!
        assert_eq!(summary.nec_vendors.len(), 2);
        assert_eq!(summary.total_1099_nec, dec("11000.00"));
        let harv = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-HARVEST")
            .unwrap();
        assert_eq!(harv.reportable_amount, dec("8500.00"));
        assert_eq!(harv.excluded_card_or_pse_amount, dec("1200.00"));

        // Excluded Corporate: Midwest Ag Supply Inc. ($12,000)
        assert_eq!(summary.excluded_corporate_vendors.len(), 1);
        assert_eq!(summary.excluded_corporate_vendors[0].vendor_id, "V-AGCORP");

        // Below Threshold: Sam Rivera ($450 check, $900 PayPal excluded under 1099-K)
        assert_eq!(summary.below_threshold_vendors.len(), 1);
        assert_eq!(summary.below_threshold_vendors[0].vendor_id, "V-FREELANCE");
        assert_eq!(summary.below_threshold_vendors[0].reportable_amount, dec("450.00"));
        assert_eq!(summary.below_threshold_vendors[0].excluded_card_or_pse_amount, dec("900.00"));

        // Total excluded 1099-K card/PSE = $1,200 + $900 = $2,100
        assert_eq!(summary.excluded_card_1099k_total, dec("2100.00"));

        // IRIS bulk 1099 CSV export includes all 3 reportable vendors (1 MISC + 2 NEC).
        let iris = build_1099_iris_export(&ws, 2026).unwrap();
        assert_eq!(iris.rows.len(), 3);
        assert!(iris.csv_content.contains("1099-MISC"));
        assert!(iris.csv_content.contains("1099-NEC"));
        assert!(iris.csv_content.contains("38000.00"));
    }

    #[test]
    fn macrs_mid_quarter_bonus_depreciation_sec179_guard_and_partial_herd_culling() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("farm-v2"),
            CreateCompanyRequest {
                legal_name: "Callahan Farms LLC".into(),
                company_code: "CALLAHAN".into(),
                currency: bomcad_erp_core::Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        // Seed checking balance so asset funding succeeds.
        crate::accounts::record_opening_balances(
            &ws,
            crate::accounts::OpeningBalanceRequest {
                entry_id: "OPEN-FARM".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    crate::accounts::OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("500000.00"),
                        side: Some("debit".into()),
                    },
                    crate::accounts::OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("500000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Real property (27.5-yr residential / 39-yr commercial) MUST reject Section 179!
        assert!(
            register_fixed_asset_v2(
                &ws,
                RegisterFixedAssetV2Request {
                    asset_id: "BLDG-BAD".into(),
                    name: "Machine Shed".into(),
                    category: "buildings".into(),
                    in_service_date: d(2026, 4, 15),
                    cost_basis: dec("100000.00"),
                    salvage_value: Decimal::ZERO,
                    method: DepreciationMethod::Macrs39MidMonth,
                    useful_life_months: None,
                    section_179_election: Some(dec("10000.00")),
                    bonus_depreciation_elected: false,
                    bonus_depreciation_rate_override: None,
                    is_real_property: true,
                    head_count: None,
                    livestock_class: LivestockClass::None,
                    asset_account: "1500".into(),
                    funding_account: Some("1100".into()),
                    enterprise_tag: None,
                    serial_or_vin: None,
                    declining_balance_pct: None,
                    tax_regime: None,
                    notes: String::new(),
                    sign_off: owner(),
                },
            )
            .is_err(),
            "Section 179 is statutorily prohibited on 39-yr real property"
        );

        // 1. Register Q4 7-yr tractor ($100,000 placed in service Nov 10, 2026 -> >40% Q4 triggers Mid-Quarter!)
        let q4_tractor = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "TRAC-Q4".into(),
                name: "Case IH Magnum 340".into(),
                category: "machinery".into(),
                in_service_date: d(2026, 11, 10),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CORN-2026".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Q4 acquisition".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(!q4_tractor.bonus_depreciation_elected);

        // 2. Register opt-in §168(k) bonus depreciation asset (3-yr MACRS breeding hog / tractor unit, 20% in 2026!).
        let bonus_asset = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "BOAR-3YR".into(),
                name: "Breeding Boar Herd (3-yr MACRS)".into(),
                category: "livestock".into(),
                in_service_date: d(2026, 2, 15),
                cost_basis: dec("10000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs3,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: true,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: Some(DepreciationTaxRegime::TcjaPhaseDown),
                notes: "Opt-in 2026 20% bonus depreciation".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(bonus_asset.bonus_depreciation_elected);

        // 3. Register purchased breeding cow herd of 10 head ($25,000 = $2,500/head) placed in service Jan 2024 (held > 24 months for §1231!).
        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "HERD-ANGUS-10".into(),
                name: "Purchased Angus Cow Herd (10 Head)".into(),
                category: "livestock".into(),
                in_service_date: d(2024, 1, 15),
                cost_basis: dec("25000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: Some(10),
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CATTLE".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "10-head herd".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Check Mid-Quarter trigger: 2026 Q4 personal property = $100,000 / $110,000 = 90.9% > 40%!
        let all_assets = list_fixed_assets(&ws).unwrap();
        assert!(is_mid_quarter_convention_triggered(&all_assets, 2026));

        // Post 2026 depreciation run!
        let run = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(run.mid_quarter_triggered);
        assert_eq!(run.total_bonus_depreciation, dec("2000.00"));
        // Q4 7-yr MACRS Mid-Quarter Year 1 = 3.57% * $100,000 = $3,570.00 (NOT $14,290 HY!).
        let trac_line = run.lines.iter().find(|l| l.asset_id == "TRAC-Q4").unwrap();
        assert_eq!(trac_line.total_depreciation, dec("3570.00"));
        assert!(trac_line.convention.contains("MQ"));

        // Partial cull 3 of 10 breeding cows in 2026 for $9,000 proceeds (pro-rata cost $7,500)!
        // Because 2026 depreciation was ALREADY posted for HERD-ANGUS-10, safe disposal-year
        // depreciation guard MUST NOT double-depreciate!
        let cull = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "CULL-2026-3HD".into(),
                asset_id: "HERD-ANGUS-10".into(),
                disposal_date: d(2026, 12, 31),
                sale_proceeds: dec("9000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                culled_head_count: Some(3),
                auto_post_disposal_year_depreciation: true,
                notes: "Culled 3 open cows".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(cull.culled_head_count, Some(3));
        assert!(cull.is_partial_disposal);
        assert_eq!(cull.disposal_year_depreciation_posted, Decimal::ZERO);
        assert!(
            cull.section_1245_recapture > Decimal::ZERO && cull.section_1231_gain_loss > Decimal::ZERO,
            "3 culled cows sold above original $7,500 pro-rata cost split into §1245 recapture AND §1231 capital gain: {cull:?}"
        );

        // Herd remains active with 7 remaining head and 70% remaining cost basis ($17,500)!
        let updated_herd = list_fixed_assets(&ws)
            .unwrap()
            .into_iter()
            .find(|a| a.asset_id == "HERD-ANGUS-10")
            .unwrap();
        assert_eq!(updated_herd.status, "active");
        assert_eq!(updated_herd.remaining_head_count, Some(7));
        assert_eq!(updated_herd.cost_basis, dec("17500.00"));

        // Verify GL Trial Balance split into 4910 (§1231) and 4920 (§1245)!
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert_eq!(
            -tb.account_debit_minus_credit("4910"),
            cull.section_1231_gain_loss
        );
        assert_eq!(
            -tb.account_debit_minus_credit("4920"),
            cull.section_1245_recapture
        );
    }

    #[test]
    fn head_count_disposed_alias_performs_partial_breeding_herd_cull_and_macrs_aliases_parse() {
        // Verify MACRS real-property aliases deserialize cleanly.
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs27_5\"").unwrap(),
            DepreciationMethod::Macrs27_5MidMonth
        );
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs_27_5\"").unwrap(),
            DepreciationMethod::Macrs27_5MidMonth
        );
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs39\"").unwrap(),
            DepreciationMethod::Macrs39MidMonth
        );
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs_39\"").unwrap(),
            DepreciationMethod::Macrs39MidMonth
        );

        let (_tmp, ws) = new_vault();
        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "HERD-BREED-20".into(),
                name: "Purchased Breeding Cows (20 Head)".into(),
                category: "livestock".into(),
                in_service_date: d(2024, 1, 10),
                cost_basis: dec("40000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: Some(20),
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CATTLE".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "20-head breeding herd".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Deserialize payload using legacy/UI alias `head_count_disposed` instead of `culled_head_count`.
        let req: DisposeFixedAssetV2Request = serde_json::from_value(serde_json::json!({
            "disposal_id": "CULL-ALIAS-4HD",
            "asset_id": "HERD-BREED-20",
            "disposal_date": "2026-06-15",
            "sale_proceeds": "9200.00",
            "proceeds_account": "1100",
            "head_count_disposed": 4,
            "sign_off": { "confirmed": true, "actor_id": "derek", "role": "admin" }
        }))
        .unwrap();
        assert_eq!(req.culled_head_count, Some(4));

        let disp = dispose_fixed_asset_v2(&ws, req).unwrap();
        assert!(disp.is_partial_disposal);
        assert_eq!(disp.culled_head_count, Some(4));
        assert_eq!(disp.cost_basis, dec("8000.00"));

        // Must NOT dispose the entire herd: 16 head and $32,000 cost basis remain active!
        let herd = list_fixed_assets(&ws)
            .unwrap()
            .into_iter()
            .find(|a| a.asset_id == "HERD-BREED-20")
            .unwrap();
        assert_eq!(herd.status, "active");
        assert!(herd.disposal.is_none());
        assert_eq!(herd.remaining_head_count, Some(16));
        assert_eq!(herd.cost_basis, dec("32000.00"));
        assert_eq!(herd.partial_disposals.len(), 1);
    }

    #[test]
    fn reversing_loan_payment_restores_balance_status_and_master_store() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;
        use crate::reports::{ReverseJournalRequest, reverse_journal};

        let dir = TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            CompanyCode::new("FARM01"),
            dir.path().join("attachments"),
            None,
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-LOAN-TEST".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-TRACTOR-1".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Farm Credit Services".into(),
                liability_account: Some("2500".into()),
                original_principal: dec("20000.00"),
                credit_limit: None,
                apr_percent: dec("6.00"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2028, 1, 15),
                payment_frequency: PaymentFrequency::Monthly,
                term_periods: Some(24),
                proceeds_account: Some("1100".into()),
                enterprise_tag: Some("GRAIN".into()),
                is_mortgage: None,
                notes: "Equipment note".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Pay off the entire $20,000 loan + $500 interest -> status becomes "paid_off".
        let payoff = record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: "PAY-FULL-01".into(),
                loan_id: "LOAN-TRACTOR-1".into(),
                date: d(2026, 6, 1),
                total_payment: Some(dec("20500.00")),
                principal_amount: Some(dec("20000.00")),
                interest_amount: Some(dec("500.00")),
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: "Full payoff".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let paid_off_loan = list_loans(&ws)
            .unwrap()
            .into_iter()
            .find(|l| l.loan_id == "LOAN-TRACTOR-1")
            .unwrap();
        assert_eq!(paid_off_loan.current_principal_balance, dec("0.00"));
        assert_eq!(paid_off_loan.status, "paid_off");
        assert_eq!(paid_off_loan.last_activity_date, Some(d(2026, 6, 1)));
        assert_eq!(list_loan_payments(&ws, Some("LOAN-TRACTOR-1"), None).unwrap().len(), 1);

        // Reverse the payoff journal entry!
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: payoff.journal_entry_id.clone(),
                date: d(2026, 6, 2),
                reason: "Reversed erroneous payoff".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Subledger balance, status, last_activity_date, and payment list MUST all restore!
        let restored = list_loans(&ws)
            .unwrap()
            .into_iter()
            .find(|l| l.loan_id == "LOAN-TRACTOR-1")
            .unwrap();
        assert_eq!(restored.current_principal_balance, dec("20000.00"));
        assert_eq!(restored.total_principal_paid, dec("0.00"));
        assert_eq!(restored.total_interest_paid, dec("0.00"));
        assert_eq!(restored.status, "active");
        assert_eq!(restored.last_activity_date, Some(d(2026, 1, 15)));
        assert!(list_loan_payments(&ws, Some("LOAN-TRACTOR-1"), None).unwrap().is_empty());

        // MasterStore projection MUST also reflect restored balance and Active status immediately!
        let master_loan = tenant_db
            .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-TRACTOR-1"))
            .unwrap()
            .expect("master loan exists");
        assert_eq!(master_loan.data.current_balance, dec("20000.00"));
        assert_eq!(master_loan.data.status, MasterLoanStatus::Active);
    }

    #[test]
    fn farm_macrs_150db_tables_match_irs_pub_946_table_a14_and_obbba_limits() {
        // Every 150% DB HY and MQ table must sum to exact 1.0000.
        for method in [
            DepreciationMethod::Macrs3_150Db,
            DepreciationMethod::Macrs5_150Db,
            DepreciationMethod::Macrs7_150Db,
            DepreciationMethod::Macrs10_150Db,
            DepreciationMethod::Macrs15_150Db,
            DepreciationMethod::Macrs20_150Db,
        ] {
            let hy = method.macrs_table().expect("HY table");
            let sum: Decimal = hy.iter().map(|s| s.parse::<Decimal>().unwrap()).sum();
            assert_eq!(sum, Decimal::ONE, "HY 150% DB sum mismatch for {method:?}");
            for q in 0..4 {
                let mq = method.macrs_mid_quarter_table(q).expect("MQ table");
                let mq_sum: Decimal = mq.iter().map(|s| s.parse::<Decimal>().unwrap()).sum();
                assert_eq!(mq_sum, Decimal::ONE, "MQ Q{} 150% DB sum mismatch for {method:?}", q + 1);
            }
        }

        // Verify post-TCJA (>= 2018) ag_farm defaults to 200% DB for 3/5/7/10-yr machinery
        // and 150% DB for 15/20-yr structures, while pre-2018 ag_farm defaults to 150% DB.
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 5),
            DepreciationMethod::Macrs5
        );
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 7),
            DepreciationMethod::Macrs7
        );
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 10),
            DepreciationMethod::Macrs10
        );
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 15),
            DepreciationMethod::Macrs15_150Db
        );
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 20),
            DepreciationMethod::Macrs20_150Db
        );
        assert_eq!(
            DepreciationMethod::default_for_profile_in_year(Some(BusinessProfile::AgFarm), 7, 2017),
            DepreciationMethod::Macrs7_150Db
        );
        assert_eq!(
            DepreciationMethod::default_for_profile_in_year(Some(BusinessProfile::AgFarm), 10, 2017),
            DepreciationMethod::Macrs10_150Db
        );
        assert_eq!(
            DepreciationMethod::default_for_profile(Some(BusinessProfile::SmbGeneral), 7),
            DepreciationMethod::Macrs7
        );

        // Verify serde aliases for 150% DB methods.
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs_7_150db\"").unwrap(),
            DepreciationMethod::Macrs7_150Db
        );
        assert_eq!(
            serde_json::from_str::<DepreciationMethod>("\"macrs10_150\"").unwrap(),
            DepreciationMethod::Macrs10_150Db
        );

        // Verify statutory Section 179 & Bonus options (TCJA vs OBBBA 2025).
        assert_eq!(
            statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::TcjaPhaseDown),
            (Decimal::from(1_250_000), Decimal::from(3_130_000))
        );
        assert_eq!(
            statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::Obbba2025),
            (Decimal::from(2_500_000), Decimal::from(4_000_000))
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_regime(2025, DepreciationTaxRegime::TcjaPhaseDown),
            dec("0.40")
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_regime(2025, DepreciationTaxRegime::Obbba2025),
            dec("1.00")
        );

        // End-to-end 7-year and 10-year 150% DB farm machinery depreciation vs IRS Pub. 946 Table A-14.
        let (_tmp, ws) = new_vault();
        let combine = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "COMBINE-7YR".into(),
                name: "John Deere S780 Combine".into(),
                category: "machinery".into(),
                in_service_date: d(2025, 4, 10),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: Some("CORN".into()),
                serial_or_vin: None,
                declining_balance_pct: Some(150),
                tax_regime: Some(DepreciationTaxRegime::Obbba2025),
                notes: "7-yr 150% DB farm machinery".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(combine.method, DepreciationMethod::Macrs7_150Db);

        let bin = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "GRAINBIN-10YR".into(),
                name: "Single-Purpose Hog Barn".into(),
                category: "structures".into(),
                in_service_date: d(2025, 5, 1),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs10_150Db,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: Some(DepreciationTaxRegime::Obbba2025),
                notes: "10-yr 150% DB ag structure".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(bin.method, DepreciationMethod::Macrs10_150Db);

        let run_2025 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-150DB-2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: Some(DepreciationTaxRegime::Obbba2025),
                sign_off: owner(),
            },
        )
        .unwrap();
        let c25 = run_2025.lines.iter().find(|l| l.asset_id == "COMBINE-7YR").unwrap();
        let b25 = run_2025.lines.iter().find(|l| l.asset_id == "GRAINBIN-10YR").unwrap();
        // Table A-14 Year 1: 7-yr = 10.71%, 10-yr = 7.50%
        assert_eq!(c25.regular_depreciation, dec("10710.00"));
        assert_eq!(b25.regular_depreciation, dec("7500.00"));

        let run_2026 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-150DB-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: Some(DepreciationTaxRegime::Obbba2025),
                sign_off: owner(),
            },
        )
        .unwrap();
        let c26 = run_2026.lines.iter().find(|l| l.asset_id == "COMBINE-7YR").unwrap();
        let b26 = run_2026.lines.iter().find(|l| l.asset_id == "GRAINBIN-10YR").unwrap();
        // Table A-14 Year 2: 7-yr = 19.13%, 10-yr = 13.88%
        assert_eq!(c26.regular_depreciation, dec("19130.00"));
        assert_eq!(b26.regular_depreciation, dec("13880.00"));

        // Verify schedule has statutory_options and zero "-0.00" strings anywhere in serialized JSON.
        let sched = fixed_asset_schedule(&ws, 2026).unwrap();
        assert!(sched.statutory_options.is_some());
        let json = serde_json::to_string(&sched).unwrap();
        assert!(!json.contains("-0.00"), "schedule must never contain -0.00: {json}");
    }

    #[test]
    fn form_1099_threshold_uses_600_through_2025_and_2000_from_2026() {
        assert_eq!(form_1099_threshold(2024), dec("600.00"));
        assert_eq!(form_1099_threshold(2025), dec("600.00"));
        assert_eq!(form_1099_threshold(2026), dec("2000.00"));
        assert_eq!(form_1099_threshold(2027), dec("2000.00"));

        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("obbba-1099"),
            CreateCompanyRequest {
                legal_name: "Cedar Creek Farms LLC".into(),
                company_code: "CCF1".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("47-1112223".into()),
                street: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        crate::accounts::record_opening_balances(
            &ws,
            crate::accounts::OpeningBalanceRequest {
                entry_id: "OPEN-1099-OBBBA".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    crate::accounts::OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    crate::accounts::OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-FENCE".into(),
                legal_name: "Prairie Fence & Welding".into(),
                tin_or_ein: "123-45-6789".into(),
                entity_type: VendorEntityType::SoleProp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: Some("200 County Rd 4, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-SPRAY".into(),
                legal_name: "Platte Aerial Applicators".into(),
                tin_or_ein: "98-7654321".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: Some("500 Airfield Rd, Fremont, NE 68025".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // $1,200 in 2025 meets the $600 threshold; $1,200 in 2026 stays below the $2,000 threshold.
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-2025-FENCE".into(),
                vendor_id: "V-FENCE".into(),
                date: d(2025, 8, 10),
                amount: dec("1200.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "2025 fence work".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-2026-FENCE".into(),
                vendor_id: "V-FENCE".into(),
                date: d(2026, 4, 15),
                amount: dec("1200.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "2026 fence work".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-2026-SPRAY".into(),
                vendor_id: "V-SPRAY".into(),
                date: d(2026, 6, 20),
                amount: dec("2100.00"),
                payment_channel: PaymentChannel::Ach,
                expense_account: "6360".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "2026 aerial spraying".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let sum_2025 = compute_1099_summary(&ws, 2025).unwrap();
        assert_eq!(sum_2025.reporting_threshold, dec("600.00"));
        assert_eq!(sum_2025.nec_vendors.len(), 1);
        assert_eq!(sum_2025.nec_vendors[0].vendor_id, "V-FENCE");
        assert!(sum_2025.below_threshold_vendors.is_empty());

        let sum_2026 = compute_1099_summary(&ws, 2026).unwrap();
        assert_eq!(sum_2026.reporting_threshold, dec("2000.00"));
        assert_eq!(sum_2026.nec_vendors.len(), 1);
        assert_eq!(sum_2026.nec_vendors[0].vendor_id, "V-SPRAY");
        assert_eq!(sum_2026.below_threshold_vendors.len(), 1);
        assert_eq!(sum_2026.below_threshold_vendors[0].vendor_id, "V-FENCE");
        assert!(
            sum_2026.below_threshold_vendors[0]
                .exclusion_reason
                .as_deref()
                .unwrap_or("")
                .contains("$2000.00")
        );
    }

    #[test]
    fn form_1099_misc_box6_vet_receipt_cash_only_quick_entry_and_post_tcja_farm_macrs() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;
        use crate::receipts::{
            ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
            ingest_receipt,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("AG1099");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-AG1099".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Incorporated vet clinic (C-Corp) paid on 6310 -> reportable on 1099-MISC Box 6.
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-VET-CORP".into(),
                legal_name: "Cedar Valley Veterinary Clinic PC".into(),
                tin_or_ein: "47-5556667".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::MiscMedical,
                is_attorney_or_medical: false,
                address: Some("100 Vet Way, Ames, IA 50010".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-VET-CORP".into(),
                vendor_id: "V-VET-CORP".into(),
                date: d(2026, 4, 10),
                amount: dec("2600.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6310".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: Some("CATTLE-2026".into()),
                memo: "Herd pregnancy checks".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Unprofiled quick-entry ACH vet payment on 6310 -> 1099-MISC Box 6 + missing_w9 flagged.
        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test.vet_qe").unwrap();
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "QE-VET-ACH-1".into(),
                    company: company.clone(),
                    posting_date: d(2026, 5, 12),
                    document_date: d(2026, 5, 12),
                    period: FiscalPeriod::from_date(d(2026, 5, 12)),
                    reference: "ACH-VET-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6310", dec("2400.00"), Currency::USD, "Vet call")
                            .with_dimensions(
                                DimensionTags::new().with_custom("payee", "Prairie Animal Clinic"),
                            ),
                        JournalLine::credit("1100", dec("2400.00"), Currency::USD, "ACH payment"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 3. Tracked custom-hire vendor paid via approved receipt with patronage credit (-$320 on 4130)
        // and a second receipt booked to unpaid AP (2100): only net cash settlement counts on cash basis.
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-COOP-HIRE".into(),
                legal_name: "Heartland Custom Application".into(),
                tin_or_ein: "47-8889990".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: false,
                sign_off: owner(),
            },
        )
        .unwrap();
        let rcpt_cash = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "custom-hire-cash.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Heartland Custom Application\nDate: 2026-06-01\nCustom spraying $2,500.00\nPatronage credit -$320.00\nTOTAL DUE: $2,180.00"
                        .into(),
                ),
                search_statement_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: rcpt_cash.receipt_id,
                date: d(2026, 6, 1),
                vendor: "Heartland Custom Application".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![
                    ReceiptSplitLine {
                        category_account: "6130".into(),
                        amount: dec("2500.00"),
                        job_or_wbs: None,
                        memo: "Custom spraying".into(),
                    },
                    ReceiptSplitLine {
                        category_account: "4130".into(),
                        amount: dec("-320.00"),
                        job_or_wbs: None,
                        memo: "Patronage credit".into(),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        let rcpt_ap = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "custom-hire-ap.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Heartland Custom Application\nDate: 2026-06-15\nCustom baling\nTOTAL DUE: $900.00"
                        .into(),
                ),
                search_statement_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: rcpt_ap.receipt_id,
                date: d(2026, 6, 15),
                vendor: "Heartland Custom Application".into(),
                paid_from_account: "2100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6130".into(),
                    amount: dec("900.00"),
                    job_or_wbs: None,
                    memo: "Unpaid custom baling".into(),
                }],
                sign_off: owner(),
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();
        assert_eq!(summary.misc_medical_vendors.len(), 2);
        assert_eq!(summary.total_1099_misc_medical, dec("5000.00"));
        assert!(summary.excluded_corporate_vendors.is_empty());

        let unprofiled_vet = summary
            .misc_medical_vendors
            .iter()
            .find(|v| v.legal_name == "Prairie Animal Clinic")
            .expect("unprofiled vet row");
        assert_eq!(unprofiled_vet.form_1099_type, Form1099Type::MiscMedical);
        assert!(unprofiled_vet.missing_w9);
        assert!(!unprofiled_vet.w9_on_file);
        assert!(summary.missing_w9_vendor_ids.contains(&unprofiled_vet.vendor_id));

        let coop_nec = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-COOP-HIRE")
            .expect("coop custom hire row");
        assert_eq!(coop_nec.reportable_amount, dec("2180.00"));
        assert!(coop_nec.missing_w9);
        assert!(summary.missing_w9_vendor_ids.contains(&"V-COOP-HIRE".to_string()));

        // 4. Post-TCJA ag_farm 7-yr tractor defaults to 200% DB (14.29% Year 1); 20-yr barn stays 150% DB;
        // pre-2018 7-yr equipment defaults to 150% DB; explicit 150% DB election is honored.
        let tractor_2026 = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "TRACTOR-2026".into(),
                name: "Row Crop Tractor".into(),
                category: "machinery".into(),
                in_service_date: d(2026, 3, 1),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Post-TCJA 200% DB default".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(tractor_2026.method, DepreciationMethod::Macrs7);

        let shed_2026 = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "SHED-2026".into(),
                name: "Machine Shed".into(),
                category: "buildings".into(),
                in_service_date: d(2026, 4, 1),
                cost_basis: dec("80000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs20,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1510".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "20-yr farm building stays 150% DB".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(shed_2026.method, DepreciationMethod::Macrs20_150Db);

        let pre_tcja_disk = register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "DISK-2017".into(),
                name: "2017 Field Disk".into(),
                category: "machinery".into(),
                in_service_date: d(2017, 5, 1),
                cost_basis: dec("40000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Pre-TCJA 150% DB default".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(pre_tcja_disk.method, DepreciationMethod::Macrs7_150Db);

        let dep_run = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-TCJA-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec!["TRACTOR-2026".into()],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(dep_run.lines[0].regular_depreciation, dec("14290.00"));
    }

    #[test]
    fn section_179_business_income_carryforward_prevents_double_deduction_and_recovers_in_later_years()
    {
        let (_tmp, ws) = new_vault();

        // Asset 1: $100,000 7-yr tractor with full $100,000 § 179 election and 100% OBBBA bonus enabled.
        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "CF-FULL-179".into(),
                name: "Row Crop Tractor".into(),
                category: "machinery".into(),
                in_service_date: d(2025, 4, 1),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: Some(dec("100000.00")),
                bonus_depreciation_elected: true,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Full § 179 election tested under income cap".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let yr1 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec!["CF-FULL-179".into()],
                business_income_limit: Some(dec("30000.00")),
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(yr1.lines.len(), 1);
        assert_eq!(yr1.lines[0].section_179_amount, dec("30000.00"));
        assert_eq!(yr1.lines[0].bonus_depreciation_amount, Decimal::ZERO);
        assert_eq!(yr1.lines[0].regular_depreciation, Decimal::ZERO);
        assert_eq!(yr1.lines[0].total_depreciation, dec("30000.00"));
        assert_eq!(yr1.lines[0].section_179_carryforward, dec("70000.00"));
        assert_eq!(yr1.section_179_carryforward, dec("70000.00"));

        let after_yr1 = list_fixed_assets(&ws)
            .unwrap()
            .into_iter()
            .find(|a| a.asset_id == "CF-FULL-179")
            .unwrap();
        assert_eq!(after_yr1.accumulated_depreciation, dec("30000.00"));
        assert_eq!(after_yr1.section_179_carryforward, dec("70000.00"));

        let yr2 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec!["CF-FULL-179".into()],
                business_income_limit: Some(dec("50000.00")),
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(yr2.lines[0].section_179_amount, dec("50000.00"));
        assert_eq!(yr2.lines[0].bonus_depreciation_amount, Decimal::ZERO);
        assert_eq!(yr2.lines[0].regular_depreciation, Decimal::ZERO);
        assert_eq!(yr2.lines[0].section_179_carryforward, dec("20000.00"));
        assert_eq!(yr2.lines[0].ending_accumulated_depreciation, dec("80000.00"));

        let yr3 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-2027".into(),
                tax_year: 2027,
                posting_date: d(2027, 12, 31),
                asset_ids: vec!["CF-FULL-179".into()],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(yr3.lines[0].section_179_amount, dec("20000.00"));
        assert_eq!(yr3.lines[0].total_depreciation, dec("20000.00"));
        assert_eq!(yr3.lines[0].section_179_carryforward, Decimal::ZERO);
        assert_eq!(yr3.lines[0].ending_accumulated_depreciation, dec("100000.00"));
        assert_eq!(yr3.lines[0].ending_adjusted_basis, Decimal::ZERO);

        let yr4 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-2028".into(),
                tax_year: 2028,
                posting_date: d(2028, 12, 31),
                asset_ids: vec!["CF-FULL-179".into()],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(yr4.lines.is_empty());

        // Asset 2: partial $60,000 § 179 election + MACRS on remaining $40,000 basis.
        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "CF-PARTIAL-179".into(),
                name: "16-Row Planter".into(),
                category: "machinery".into(),
                in_service_date: d(2025, 5, 1),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: Some(dec("60000.00")),
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Partial § 179 with MACRS remainder".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let p1 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-P-2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec!["CF-PARTIAL-179".into()],
                business_income_limit: Some(dec("20000.00")),
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(p1.lines[0].section_179_amount, dec("20000.00"));
        assert_eq!(p1.lines[0].section_179_carryforward, dec("40000.00"));
        // MACRS Year 1 applies to $40,000 ($100,000 - $60,000 elected), yielding $5,716.00.
        assert_eq!(p1.lines[0].regular_depreciation, dec("5716.00"));

        let p2 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "CF-P-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec!["CF-PARTIAL-179".into()],
                business_income_limit: Some(dec("100000.00")),
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(p2.lines[0].section_179_amount, dec("40000.00"));
        assert_eq!(p2.lines[0].section_179_carryforward, Decimal::ZERO);
        assert_eq!(p2.lines[0].regular_depreciation, dec("9796.00"));

        for yr in 2027..=2032 {
            post_depreciation_run_v2(
                &ws,
                PostDepreciationRunV2Request {
                    run_id: format!("CF-P-{yr}"),
                    tax_year: yr,
                    posting_date: d(yr, 12, 31),
                    asset_ids: vec!["CF-PARTIAL-179".into()],
                    business_income_limit: None,
                    tax_regime: None,
                    sign_off: owner(),
                },
            )
            .unwrap();
        }
        let finished = list_fixed_assets(&ws)
            .unwrap()
            .into_iter()
            .find(|a| a.asset_id == "CF-PARTIAL-179")
            .unwrap();
        assert_eq!(finished.accumulated_depreciation, dec("100000.00"));
        assert_eq!(finished.net_book_value, Decimal::ZERO);
    }

    #[test]
    fn obbba_2025_defaults_for_2025_plus_and_enforces_jan_19_bonus_cutoff() {
        assert_eq!(
            StatutoryDepreciationOptions::for_year(2024).default_regime,
            DepreciationTaxRegime::TcjaPhaseDown
        );
        assert_eq!(
            StatutoryDepreciationOptions::for_year(2025).default_regime,
            DepreciationTaxRegime::Obbba2025
        );
        let opts_2025 = StatutoryDepreciationOptions::for_year(2025);
        assert_eq!(opts_2025.obbba_section_179_max, Decimal::from(2_500_000));
        assert_eq!(
            opts_2025.obbba_section_179_phaseout,
            Decimal::from(4_000_000)
        );
        let opts_2026 = StatutoryDepreciationOptions::for_year(2026);
        assert_eq!(opts_2026.default_regime, DepreciationTaxRegime::Obbba2025);
        assert_eq!(opts_2026.obbba_section_179_max, Decimal::from(2_560_000));
        assert_eq!(
            opts_2026.obbba_section_179_phaseout,
            Decimal::from(4_090_000)
        );
        assert_eq!(
            statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::Obbba2025),
            (Decimal::from(2_500_000), Decimal::from(4_000_000))
        );
        assert_eq!(
            statutory_section_179_limits_for_regime(2026, DepreciationTaxRegime::Obbba2025),
            (Decimal::from(2_560_000), Decimal::from(4_090_000))
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_date(d(2024, 6, 15), DepreciationTaxRegime::Obbba2025),
            dec("0.60")
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_date(d(2025, 1, 19), DepreciationTaxRegime::Obbba2025),
            dec("0.40")
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_date(d(2025, 1, 20), DepreciationTaxRegime::Obbba2025),
            dec("1.00")
        );
        assert_eq!(
            statutory_bonus_depreciation_rate_for_date(d(2026, 2, 1), DepreciationTaxRegime::TcjaPhaseDown),
            dec("0.20")
        );

        let (_tmp, ws) = new_vault();
        for (id, dt, regime) in [
            ("CUTOFF-JAN19", d(2025, 1, 19), None),
            ("CUTOFF-JAN20", d(2025, 1, 20), None),
            (
                "EXPLICIT-TCJA",
                d(2025, 6, 15),
                Some(DepreciationTaxRegime::TcjaPhaseDown),
            ),
        ] {
            register_fixed_asset_v2(
                &ws,
                RegisterFixedAssetV2Request {
                    asset_id: id.into(),
                    name: id.into(),
                    category: "machinery".into(),
                    in_service_date: dt,
                    cost_basis: dec("10000.00"),
                    salvage_value: Decimal::ZERO,
                    method: DepreciationMethod::Macrs5,
                    useful_life_months: None,
                    section_179_election: None,
                    bonus_depreciation_elected: true,
                    bonus_depreciation_rate_override: None,
                    is_real_property: false,
                    head_count: None,
                    livestock_class: LivestockClass::None,
                    asset_account: "1500".into(),
                    funding_account: None,
                    enterprise_tag: None,
                    serial_or_vin: None,
                    declining_balance_pct: None,
                    tax_regime: regime,
                    notes: String::new(),
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        let run = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "OBBBA-CUTOFF-2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let jan19 = run.lines.iter().find(|l| l.asset_id == "CUTOFF-JAN19").unwrap();
        let jan20 = run.lines.iter().find(|l| l.asset_id == "CUTOFF-JAN20").unwrap();
        let tcja = run.lines.iter().find(|l| l.asset_id == "EXPLICIT-TCJA").unwrap();
        assert_eq!(jan19.bonus_depreciation_amount, dec("4000.00"));
        assert_eq!(jan20.bonus_depreciation_amount, dec("10000.00"));
        assert_eq!(jan20.regular_depreciation, Decimal::ZERO);
        assert_eq!(tcja.bonus_depreciation_amount, dec("4000.00"));
    }

    #[test]
    fn unprofiled_repair_6250_and_equipment_rent_6240_flag_1099_and_iris_uses_box6_column() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("AG6250");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-AG6250".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test.6250").unwrap();
        for (id, acct, amt, payee) in [
            ("QE-REP-HI", "6250", "2800.00", "Miller Diesel Repair"),
            ("QE-RENT-HI", "6240", "3100.00", "Valley Equipment Rental"),
            ("QE-REP-LO", "6250", "450.00", "County Bolt Supply"),
            ("QE-VET-HI", "6310", "2600.00", "Prairie Animal Clinic"),
        ] {
            engine
                .post_journal(
                    ws.store(),
                    &actor,
                    JournalEntry {
                        id: id.into(),
                        company: company.clone(),
                        posting_date: d(2026, 5, 10),
                        document_date: d(2026, 5, 10),
                        period: FiscalPeriod::from_date(d(2026, 5, 10)),
                        reference: id.into(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: vec![
                            JournalLine::debit(acct, dec(amt), Currency::USD, payee)
                                .with_dimensions(DimensionTags::new().with_custom("payee", payee)),
                            JournalLine::credit("1100", dec(amt), Currency::USD, "Checking"),
                        ],
                        posted_by: actor.id.clone(),
                    },
                )
                .unwrap();
        }

        let summary = compute_1099_summary(&ws, 2026).unwrap();
        let repair = summary
            .nec_vendors
            .iter()
            .find(|v| v.legal_name == "Miller Diesel Repair")
            .expect("high-dollar 6250 repair flagged on 1099-NEC");
        assert!(repair.missing_w9);
        assert_eq!(repair.reportable_amount, dec("2800.00"));
        assert!(summary.missing_w9_vendor_ids.contains(&repair.vendor_id));

        let rent = summary
            .misc_rent_vendors
            .iter()
            .find(|v| v.legal_name == "Valley Equipment Rental")
            .expect("high-dollar 6240 equipment rent flagged on 1099-MISC Box 1");
        assert!(rent.missing_w9);
        assert_eq!(rent.reportable_amount, dec("3100.00"));
        assert!(summary.missing_w9_vendor_ids.contains(&rent.vendor_id));

        assert!(
            summary
                .below_threshold_vendors
                .iter()
                .any(|v| v.legal_name == "County Bolt Supply")
        );
        assert!(
            !summary
                .nec_vendors
                .iter()
                .any(|v| v.legal_name == "County Bolt Supply")
        );

        let iris = build_1099_iris_export(&ws, 2026).unwrap();
        assert!(
            iris.csv_content.starts_with(
                "TaxYear,FormType,PayerName,PayerTIN,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n"
            ),
            "{}",
            iris.csv_content
        );
        let vet_row = iris
            .rows
            .iter()
            .find(|r| r.recipient_legal_name == "Prairie Animal Clinic")
            .expect("vet row in IRIS export");
        assert_eq!(vet_row.box_1_amount, "");
        assert_eq!(vet_row.box_6_amount, "2600.00");
        let rent_row = iris
            .rows
            .iter()
            .find(|r| r.recipient_legal_name == "Valley Equipment Rental")
            .expect("rent row in IRIS export");
        assert_eq!(rent_row.box_1_amount, "3100.00");
        assert_eq!(rent_row.box_6_amount, "");
    }

    #[test]
    fn multi_bill_check_counts_all_bills_and_classifies_ap_vet_and_unprofiled_vendors() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;
        use crate::checks::{WriteCheckV2Request, write_check};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("MB1099");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-MB1099".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Profiled custom-hire vendor paid across two bills on a single check ($1,100 + $1,300 = $2,400).
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-COMBINE".into(),
                legal_name: "Platte Custom Combining LLC".into(),
                tin_or_ein: "47-1002003".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: Some("10 Grain Rd, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        let c_b1 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "COMB-1".into(),
                date: d(2026, 9, 10),
                due_date: Some(d(2026, 10, 10)),
                vendor_id: "V-COMBINE".into(),
                vendor_name: "Platte Custom Combining LLC".into(),
                printed_reference: "INV-C1".into(),
                receipt_id: None,
                offset_account: Some("6130".into()),
                description: "North 80 combining".into(),
                amount: dec("1100.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let c_b2 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "COMB-2".into(),
                date: d(2026, 9, 15),
                due_date: Some(d(2026, 10, 15)),
                vendor_id: "V-COMBINE".into(),
                vendor_name: "Platte Custom Combining LLC".into(),
                printed_reference: "INV-C2".into(),
                receipt_id: None,
                offset_account: Some("6130".into()),
                description: "South 80 combining".into(),
                amount: dec("1300.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-MB-COMB".into()),
                check_number: Some("4001".into()),
                bank_account_code: "1100".into(),
                date: d(2026, 9, 25),
                payee_vendor_id: Some("V-COMBINE".into()),
                payee_name: "Platte Custom Combining LLC".into(),
                memo: "Settle both combining bills".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec![c_b1.internal_bill_id, c_b2.internal_bill_id],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Profiled C-Corp vet clinic created with default Nec, paid on 6310 via multi-bill check -> Box 6.
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-VET-PC".into(),
                legal_name: "Boone Veterinary Associates PC".into(),
                tin_or_ein: "47-4445556".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: Some("220 Main St, Boone, IA 50036".into()),
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        let v_b1 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "VET-PC-1".into(),
                date: d(2026, 4, 5),
                due_date: Some(d(2026, 5, 5)),
                vendor_id: "V-VET-PC".into(),
                vendor_name: "Boone Veterinary Associates PC".into(),
                printed_reference: "V-101".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Spring herd vaccinations".into(),
                amount: dec("1400.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let v_b2 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "VET-PC-2".into(),
                date: d(2026, 4, 18),
                due_date: Some(d(2026, 5, 18)),
                vendor_id: "V-VET-PC".into(),
                vendor_name: "Boone Veterinary Associates PC".into(),
                printed_reference: "V-102".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Pregnancy testing".into(),
                amount: dec("1200.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-MB-VETPC".into()),
                check_number: Some("4002".into()),
                bank_account_code: "1100".into(),
                date: d(2026, 4, 28),
                payee_vendor_id: Some("V-VET-PC".into()),
                payee_name: "Boone Veterinary Associates PC".into(),
                memo: "Settle April vet bills".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec![v_b1.internal_bill_id, v_b2.internal_bill_id],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. Unprofiled vet vendor paid across two 6310 bills on one check -> synthesized Box 6 + missing W-9.
        let uv_b1 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "UVET-1".into(),
                date: d(2026, 6, 2),
                due_date: Some(d(2026, 7, 2)),
                vendor_id: "V-UNPROF-VET".into(),
                vendor_name: "Cedar Creek Large Animal Vet".into(),
                printed_reference: "UV-1".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Calf scours treatment".into(),
                amount: dec("1150.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let uv_b2 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "UVET-2".into(),
                date: d(2026, 6, 12),
                due_date: Some(d(2026, 7, 12)),
                vendor_id: "V-UNPROF-VET".into(),
                vendor_name: "Cedar Creek Large Animal Vet".into(),
                printed_reference: "UV-2".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Bull breeding soundness".into(),
                amount: dec("1250.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-MB-UVET".into()),
                check_number: Some("4003".into()),
                bank_account_code: "1100".into(),
                date: d(2026, 6, 20),
                payee_vendor_id: Some("V-UNPROF-VET".into()),
                payee_name: "Cedar Creek Large Animal Vet".into(),
                memo: "June vet care".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec![uv_b1.internal_bill_id, uv_b2.internal_bill_id],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Unprofiled repair shop paid on 6250 via AP bill payment -> synthesized 1099-NEC + missing W-9.
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "UREP-1".into(),
                date: d(2026, 7, 1),
                due_date: Some(d(2026, 7, 31)),
                vendor_id: "V-UNPROF-REP".into(),
                vendor_name: "Heartland Diesel & Hydraulic".into(),
                printed_reference: "R-701".into(),
                receipt_id: None,
                offset_account: Some("6250".into()),
                description: "Combine hydraulic pump overhaul".into(),
                amount: dec("2200.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-UREP-1".into(),
                bill_id: "UREP-1".into(),
                vendor_id: Some("V-UNPROF-REP".into()),
                date: d(2026, 7, 15),
                amount: dec("2200.00"),
                pay_from_account: "1100".into(),
                reference: "ACH-REP-701".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();
        assert!(summary.excluded_corporate_vendors.is_empty());

        let combine_row = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-COMBINE")
            .expect("multi-bill custom combiner row");
        assert_eq!(combine_row.reportable_amount, dec("2400.00"));
        assert_eq!(combine_row.payment_count, 2);

        let unprof_rep = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-UNPROF-REP")
            .expect("unprofiled 6250 AP repair row");
        assert_eq!(unprof_rep.reportable_amount, dec("2200.00"));
        assert!(unprof_rep.missing_w9);
        assert!(summary.missing_w9_vendor_ids.contains(&"V-UNPROF-REP".to_string()));

        let vet_pc = summary
            .misc_medical_vendors
            .iter()
            .find(|v| v.vendor_id == "V-VET-PC")
            .expect("profiled C-Corp vet routed to 1099-MISC Box 6");
        assert_eq!(vet_pc.form_1099_type, Form1099Type::MiscMedical);
        assert_eq!(vet_pc.reportable_amount, dec("2600.00"));
        assert_eq!(vet_pc.payment_count, 2);

        let unprof_vet = summary
            .misc_medical_vendors
            .iter()
            .find(|v| v.vendor_id == "V-UNPROF-VET")
            .expect("unprofiled multi-bill AP vet routed to 1099-MISC Box 6");
        assert_eq!(unprof_vet.form_1099_type, Form1099Type::MiscMedical);
        assert_eq!(unprof_vet.reportable_amount, dec("2400.00"));
        assert_eq!(unprof_vet.payment_count, 2);
        assert!(unprof_vet.missing_w9);
        assert!(summary.missing_w9_vendor_ids.contains(&"V-UNPROF-VET".to_string()));

        let iris = build_1099_iris_export(&ws, 2026).unwrap();
        assert_eq!(iris.total_1099_nec, dec("4600.00"));
        assert_eq!(iris.total_1099_misc_medical, dec("5000.00"));
        let iris_vet_pc = iris
            .rows
            .iter()
            .find(|r| r.recipient_vendor_id == "V-VET-PC")
            .expect("IRIS row for V-VET-PC");
        assert_eq!(iris_vet_pc.box_1_amount, "");
        assert_eq!(iris_vet_pc.box_6_amount, "2600.00");
        let iris_unprof_vet = iris
            .rows
            .iter()
            .find(|r| r.recipient_vendor_id == "V-UNPROF-VET")
            .expect("IRIS row for V-UNPROF-VET");
        assert_eq!(iris_unprof_vet.box_1_amount, "");
        assert_eq!(iris_unprof_vet.box_6_amount, "2400.00");
        assert!(!iris_unprof_vet.w9_on_file);
    }

    #[test]
    fn feeder_resale_livestock_disposals_report_gross_line_1a_and_basis_line_1b_on_schedule_f() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FEEDER1A");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-FEEDER".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Register 4 feeder steer lots on 1360 (Feeder Livestock Held for Resale).
        for (id, name, cost) in [
            ("STEER-GAIN", "Lot 1 Feeder Steers (Gain)", "20000.00"),
            ("STEER-LOSS", "Lot 2 Feeder Steers (Loss)", "18000.00"),
            ("STEER-EVEN", "Lot 3 Feeder Steers (Break-Even)", "5000.00"),
            ("STEER-DEAD", "Lot 4 Feeder Steer (Death Loss)", "1500.00"),
        ] {
            register_fixed_asset(
                &ws,
                RegisterFixedAssetRequest {
                    asset_id: id.into(),
                    name: name.into(),
                    category: "livestock".into(),
                    in_service_date: d(2026, 2, 1),
                    cost_basis: dec(cost),
                    salvage_value: Decimal::ZERO,
                    method: DepreciationMethod::Macrs5,
                    useful_life_months: None,
                    section_179_election: None,
                    livestock_class: LivestockClass::FeederResale,
                    asset_account: "1360".into(),
                    funding_account: Some("1100".into()),
                    enterprise_tag: Some("CATTLE-2026".into()),
                    serial_or_vin: None,
                    notes: name.into(),
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        // Dispose Loss lot first to verify negative Line 1c on Schedule F without touching Form 4797 (6590).
        let disp_loss = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "DISP-STEER-LOSS".into(),
                asset_id: "STEER-LOSS".into(),
                disposal_date: d(2026, 8, 10),
                sale_proceeds: dec("12000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: "Sold at market decline".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(disp_loss.total_gain_loss, dec("-6000.00"));
        assert_eq!(disp_loss.form_4797_part, "Schedule F Part I Line 1");

        for basis in [
            crate::types::AccountingBasis::Cash,
            crate::types::AccountingBasis::Accrual,
        ] {
            let sf_loss = crate::reports::build_schedule_f_report(
                &ws,
                d(2026, 1, 1),
                d(2026, 12, 31),
                basis,
            )
            .unwrap();
            let line = |code: &str| {
                sf_loss
                    .part_i_income
                    .iter()
                    .find(|l| l.line == code)
                    .unwrap()
                    .amount
            };
            assert_eq!(line("1a"), dec("12000.00"));
            assert_eq!(line("1b"), dec("18000.00"));
            assert_eq!(line("1c"), dec("-6000.00"));
            assert_eq!(sf_loss.gross_farm_income_line_9, dec("-6000.00"));
            assert_eq!(sf_loss.net_farm_profit_line_34, dec("-6000.00"));
            assert!(sf_loss.form_4797_part_i_iii.is_empty());
            assert_eq!(sf_loss.form_4797_net_total, Decimal::ZERO);
        }

        // Dispose Gain, Break-Even, and $0-proceeds Death Loss lots.
        for (did, aid, proceeds) in [
            ("DISP-STEER-GAIN", "STEER-GAIN", "30000.00"),
            ("DISP-STEER-EVEN", "STEER-EVEN", "5000.00"),
            ("DISP-STEER-DEAD", "STEER-DEAD", "0.00"),
        ] {
            dispose_fixed_asset(
                &ws,
                DisposeFixedAssetRequest {
                    disposal_id: did.into(),
                    asset_id: aid.into(),
                    disposal_date: d(2026, 9, 15),
                    sale_proceeds: dec(proceeds),
                    disposal_costs: Decimal::ZERO,
                    proceeds_account: "1100".into(),
                    post_to_ledger: true,
                    is_cattle_or_horse: true,
                    notes: did.into(),
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        for basis in [
            crate::types::AccountingBasis::Cash,
            crate::types::AccountingBasis::Accrual,
        ] {
            let sf = crate::reports::build_schedule_f_report(
                &ws,
                d(2026, 1, 1),
                d(2026, 12, 31),
                basis,
            )
            .unwrap();
            let line = |code: &str| {
                sf.part_i_income
                    .iter()
                    .find(|l| l.line == code)
                    .unwrap()
                    .amount
            };
            // 1a = 12,000 + 30,000 + 5,000 + 0 = 47,000; 1b = 18,000 + 20,000 + 5,000 + 1,500 = 44,500; 1c = 2,500.
            assert_eq!(line("1a"), dec("47000.00"));
            assert_eq!(line("1b"), dec("44500.00"));
            assert_eq!(line("1c"), dec("2500.00"));
            assert_eq!(sf.gross_farm_income_line_9, dec("2500.00"));
            assert_eq!(sf.net_farm_profit_line_34, dec("2500.00"));
            assert!(sf.form_4797_part_i_iii.is_empty());
            assert_eq!(sf.form_4797_net_total, Decimal::ZERO);
        }

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("1360"), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit("6590"), Decimal::ZERO);
    }

    #[test]
    fn receipt_1099_prefers_approved_vendor_and_je_dimensions_over_ocr_and_receipt_hash() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;

        use crate::receipts::{
            ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
            ingest_receipt,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("RCPT1099");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-RCPT1099".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-WELD".into(),
                legal_name: "Prairie Custom Welding LLC".into(),
                tin_or_ein: "47-8889991".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Noisy OCR vendor overridden at approval matches the tracked vendor profile.
        let r1 = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "garbled-weld.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "PR4IRIE W3LD\nDate: 2026-05-05\nCombine repair\nTOTAL $2,400.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: r1.receipt_id,
                date: d(2026, 5, 5),
                vendor: "Prairie Custom Welding LLC".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6250".into(),
                    amount: dec("2400.00"),
                    job_or_wbs: None,
                    memo: "Combine weld".into(),
                }],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Missing OCR vendor overridden at approval surfaces the real payee name rather than RCPT-<hash>.
        let r2 = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "blank-ocr-haying.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some("Date: 2026-06-10\nTOTAL $2,200.00".into()),
                search_statement_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: r2.receipt_id,
                date: d(2026, 6, 10),
                vendor: "Miller Custom Haying".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6130".into(),
                    amount: dec("2200.00"),
                    job_or_wbs: None,
                    memo: "Custom baling".into(),
                }],
                sign_off: owner(),
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();
        let tracked = summary
            .nec_vendors
            .iter()
            .find(|v| v.vendor_id == "V-WELD")
            .expect("tracked vendor matched via approved_vendor");
        assert_eq!(tracked.reportable_amount, dec("2400.00"));
        assert!(tracked.reportable);

        let unprofiled = summary
            .nec_vendors
            .iter()
            .find(|v| v.legal_name == "Miller Custom Haying")
            .expect("unprofiled vendor uses approved vendor name");
        assert_eq!(unprofiled.vendor_id, "DIRECT-miller-custom-haying");
        assert_eq!(unprofiled.reportable_amount, dec("2200.00"));
        assert!(unprofiled.missing_w9);

        for v in summary
            .nec_vendors
            .iter()
            .chain(summary.below_threshold_vendors.iter())
        {
            assert!(
                !v.vendor_id.contains("RCPT-") && !v.legal_name.contains("RCPT-"),
                "synthetic receipt hash leaked into 1099 row: {v:?}"
            );
        }
    }

    #[test]
    fn partial_herd_cull_preserves_prior_year_schedule_ties_1590_and_scales_sec179() {
        let (_tmp, ws) = new_vault();

        // Register a 10-head breeding herd in 2025 with $25,000 basis and $10,000 § 179 election.
        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "HERD-SEC179-10".into(),
                name: "Purchased Angus Breeding Herd (10 Head)".into(),
                category: "livestock".into(),
                in_service_date: d(2025, 2, 1),
                cost_basis: dec("25000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: Some(dec("10000.00")),
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: Some(10),
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CATTLE".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "10-head breeding herd with partial § 179".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2025 depreciation: $10,000 § 179 + 20% MACRS Yr 1 on remaining $15,000 = $13,000.
        let run25 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-HERD-2025".into(),
                tax_year: 2025,
                posting_date: d(2025, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let line25 = run25
            .lines
            .iter()
            .find(|l| l.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(line25.section_179_amount, dec("10000.00"));
        assert_eq!(line25.regular_depreciation, dec("3000.00"));
        assert_eq!(line25.total_depreciation, dec("13000.00"));

        let sched25_before = fixed_asset_schedule(&ws, 2025).unwrap();
        assert_eq!(sched25_before.total_cost_basis, dec("25000.00"));
        assert_eq!(sched25_before.total_accumulated_depreciation, dec("13000.00"));
        assert_eq!(sched25_before.total_net_book_value, dec("12000.00"));

        // Cull 3 of 10 head in 2026: clears $7,500 cost basis and $3,900 accumulated depreciation.
        let cull = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "CULL-HERD-2026-3HD".into(),
                asset_id: "HERD-SEC179-10".into(),
                disposal_date: d(2026, 4, 15),
                sale_proceeds: dec("9000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                culled_head_count: Some(3),
                auto_post_disposal_year_depreciation: false,
                notes: "Partial herd cull of 3 open cows".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(cull.is_partial_disposal);
        assert_eq!(cull.cost_basis, dec("7500.00"));
        assert_eq!(cull.accumulated_depreciation, dec("3900.00"));

        // Unposted 2026 schedule projects MACRS on 7/10 surviving basis ($17,500 - $7,000 = $10,500).
        let sched26_preview = fixed_asset_schedule(&ws, 2026).unwrap();
        let row26_preview = sched26_preview
            .rows
            .iter()
            .find(|r| r.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(row26_preview.cost_basis, dec("17500.00"));
        assert_eq!(row26_preview.beginning_accumulated_depreciation, dec("13000.00"));
        assert_eq!(row26_preview.current_year_depreciation, dec("3360.00"));
        assert!(!row26_preview.current_year_posted);
        assert_eq!(row26_preview.ending_accumulated_depreciation, dec("12460.00"));

        // 2026 depreciation scales prior § 179 pro-rata by 7/10 ($7,000), leaving $10,500 MACRS basis.
        // MACRS 5-year Yr 2 (32%) * $10,500 = $3,360.00.
        let run26 = post_depreciation_run_v2(
            &ws,
            PostDepreciationRunV2Request {
                run_id: "DEP-HERD-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 12, 31),
                asset_ids: vec![],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let line26 = run26
            .lines
            .iter()
            .find(|l| l.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(line26.section_179_amount, Decimal::ZERO);
        assert_eq!(line26.regular_depreciation, dec("3360.00"));
        assert_eq!(line26.total_depreciation, dec("3360.00"));
        assert_eq!(line26.ending_accumulated_depreciation, dec("12460.00"));
        assert_eq!(line26.ending_adjusted_basis, dec("5040.00"));

        // 2025 schedule stays unchanged at original 10-head basis and ties to 2025-12-31 GL 1500/1590.
        let sched25 = fixed_asset_schedule(&ws, 2025).unwrap();
        let row25 = sched25
            .rows
            .iter()
            .find(|r| r.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(row25.cost_basis, dec("25000.00"));
        assert_eq!(row25.beginning_accumulated_depreciation, Decimal::ZERO);
        assert_eq!(row25.current_year_depreciation, dec("13000.00"));
        assert_eq!(row25.ending_accumulated_depreciation, dec("13000.00"));
        assert_eq!(row25.adjusted_tax_basis, dec("12000.00"));
        assert_eq!(sched25.total_cost_basis, dec("25000.00"));
        assert_eq!(sched25.total_accumulated_depreciation, dec("13000.00"));
        assert_eq!(sched25.total_net_book_value, dec("12000.00"));
        assert!(sched25.form_4797_disposals.is_empty());

        let engine = build_finance_engine(&ws).unwrap();
        let tb25 = engine
            .trial_balance(ws.store(), ws.company(), d(2025, 12, 31))
            .unwrap();
        assert_eq!(tb25.account_debit_minus_credit("1500"), sched25.total_cost_basis);
        assert_eq!(
            -tb25.account_debit_minus_credit("1590"),
            sched25.total_accumulated_depreciation
        );

        // 2026 schedule shows 7-head basis, cleared accum depr, and ties to 2026-12-31 GL 1500/1590.
        let sched26 = fixed_asset_schedule(&ws, 2026).unwrap();
        let row26 = sched26
            .rows
            .iter()
            .find(|r| r.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(row26.cost_basis, dec("17500.00"));
        assert_eq!(row26.beginning_accumulated_depreciation, dec("13000.00"));
        assert_eq!(row26.current_year_depreciation, dec("3360.00"));
        assert!(row26.current_year_posted);
        assert_eq!(row26.ending_accumulated_depreciation, dec("12460.00"));
        assert_eq!(row26.adjusted_tax_basis, dec("5040.00"));
        assert_eq!(sched26.total_cost_basis, dec("17500.00"));
        assert_eq!(sched26.total_accumulated_depreciation, dec("12460.00"));
        assert_eq!(sched26.total_net_book_value, dec("5040.00"));
        assert_eq!(sched26.form_4797_disposals.len(), 1);

        let tb26 = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb26.is_balanced);
        assert_eq!(tb26.account_debit_minus_credit("1500"), sched26.total_cost_basis);
        assert_eq!(
            -tb26.account_debit_minus_credit("1590"),
            sched26.total_accumulated_depreciation
        );

        // 2027 roll-forward begins at 2026 ending 1590 ($12,460) and projects 19.2% * $10,500 = $2,016.
        let sched27 = fixed_asset_schedule(&ws, 2027).unwrap();
        let row27 = sched27
            .rows
            .iter()
            .find(|r| r.asset_id == "HERD-SEC179-10")
            .unwrap();
        assert_eq!(row27.cost_basis, dec("17500.00"));
        assert_eq!(row27.beginning_accumulated_depreciation, dec("12460.00"));
        assert_eq!(row27.current_year_depreciation, dec("2016.00"));
    }

    #[test]
    fn farm_mortgage_flag_and_2530_routing_separates_line_21a_and_21b() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        use crate::accounts::{CreateAccountRequest, create_account};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("MRTG21A");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-MRTG".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("500000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("500000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Custom liability account whose COA name contains "mortgage".
        create_account(
            &ws,
            CreateAccountRequest {
                code: "2535".into(),
                name: "East Pasture Mortgage Payable".into(),
                account_type: AccountType::Liability,
                role: AccountRole::LoanPayable,
                tax_line_hint: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Explicit is_mortgage = Some(true) on a generic lender routes to 6210 (Line 21a).
        let explicit_yes = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-FLAG-YES".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "First National Bank".into(),
                liability_account: Some("2520".into()),
                original_principal: dec("100000.00"),
                credit_limit: None,
                apr_percent: dec("6.00"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2036, 1, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(10),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: Some(true),
                notes: "Generic note flagged as mortgage".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(explicit_yes.is_mortgage, Some(true));
        assert_eq!(explicit_yes.notes, "Generic note flagged as mortgage");

        // 2. Liability account 2530 routes to 6210 (Line 21a) with generic lender and omitted flag.
        let acct_2530 = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-ACCT-2530".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "First National Bank".into(),
                liability_account: Some("2530".into()),
                original_principal: dec("200000.00"),
                credit_limit: None,
                apr_percent: dec("5.50"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2046, 1, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(20),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "Annual bank note".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(acct_2530.liability_account, AccountCode::from("2530"));
        assert_eq!(acct_2530.is_mortgage, None);

        // 3. Explicit is_mortgage = Some(false) opts out even on a Farm Credit lender and 2530.
        let explicit_no = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-FLAG-NO".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Farm Credit Services".into(),
                liability_account: Some("2530".into()),
                original_principal: dec("80000.00"),
                credit_limit: None,
                apr_percent: dec("6.50"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2031, 1, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(5),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: Some(false),
                notes: "Equipment note on farmland credit line".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(explicit_no.is_mortgage, Some(false));

        // 4. Mortgage keyword in notes routes to 6210 and persists on LoanRecord.
        let notes_kw = register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-NOTES-KW".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Valley Community Bank".into(),
                liability_account: Some("2500".into()),
                original_principal: dec("150000.00"),
                credit_limit: None,
                apr_percent: dec("5.75"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2041, 1, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(15),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "80-acre farmland purchase (Form 1098)".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(notes_kw.notes, "80-acre farmland purchase (Form 1098)");

        // 5. Custom COA liability account name containing "mortgage" routes to 6210.
        register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-COA-NAME".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Regional Bank".into(),
                liability_account: Some("2535".into()),
                original_principal: dec("90000.00"),
                credit_limit: None,
                apr_percent: dec("6.25"),
                origination_date: d(2026, 1, 15),
                maturity_date: d(2036, 1, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(10),
                proceeds_account: Some("1100".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "Note 4".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Replay via list_loans preserves is_mortgage and notes.
        let listed = list_loans(&ws).unwrap();
        let listed_yes = listed.iter().find(|l| l.loan_id == "LOAN-FLAG-YES").unwrap();
        assert_eq!(listed_yes.is_mortgage, Some(true));
        let listed_no = listed.iter().find(|l| l.loan_id == "LOAN-FLAG-NO").unwrap();
        assert_eq!(listed_no.is_mortgage, Some(false));
        let listed_kw = listed.iter().find(|l| l.loan_id == "LOAN-NOTES-KW").unwrap();
        assert_eq!(listed_kw.notes, "80-acre farmland purchase (Form 1098)");

        // MasterStore sync reflects mortgage vs operating interest accounts.
        let m_2530 = tenant_db
            .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-ACCT-2530"))
            .unwrap()
            .unwrap();
        assert_eq!(m_2530.data.interest_expense_account, AccountCode::from("6210"));
        let m_no = tenant_db
            .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-FLAG-NO"))
            .unwrap()
            .unwrap();
        assert_eq!(m_no.data.interest_expense_account, AccountCode::from("6215"));

        // Record payments and verify interest line account routing.
        let cases = [
            ("PMT-YES", "LOAN-FLAG-YES", "1100.00", "6210"),
            ("PMT-2530", "LOAN-ACCT-2530", "2200.00", "6210"),
            ("PMT-NO", "LOAN-FLAG-NO", "1500.00", "6215"),
            ("PMT-KW", "LOAN-NOTES-KW", "3300.00", "6210"),
            ("PMT-COA", "LOAN-COA-NAME", "400.00", "6210"),
        ];
        for (pid, lid, int_amt, expected_acct) in cases {
            let pmt = record_loan_payment(
                &ws,
                RecordLoanPaymentRequest {
                    payment_id: pid.into(),
                    loan_id: lid.into(),
                    date: d(2026, 6, 15),
                    total_payment: None,
                    principal_amount: Some(dec("1000.00")),
                    interest_amount: Some(dec(int_amt)),
                    use_actual_365_interest: false,
                    pay_from_account: "1100".into(),
                    memo: pid.into(),
                    sign_off: owner(),
                },
            )
            .unwrap();
            let je = find_existing_journal(&ws, &pmt.journal_entry_id)
                .unwrap()
                .unwrap();
            assert!(
                je.entry
                    .lines
                    .iter()
                    .any(|l| l.account == AccountCode::from(expected_acct) && l.debit == dec(int_amt)),
                "loan {lid} expected interest on {expected_acct}, lines={:?}",
                je.entry.lines
            );
        }

        // Schedule F Line 21a sums the four mortgage loans ($7,000); Line 21b holds the opt-out loan ($1,500).
        let sf = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        let line_amt = |code: &str| {
            sf.part_ii_expenses
                .iter()
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };
        assert_eq!(line_amt("21a"), dec("7000.00"));
        assert_eq!(line_amt("21b"), dec("1500.00"));

        // Omitting is_mortgage and notes in JSON deserializes cleanly via serde defaults.
        let parsed: RegisterLoanRequest = serde_json::from_value(serde_json::json!({
            "loan_id": "LOAN-JSON-DEF",
            "loan_kind": "term_loan",
            "lender_name": "First National Bank",
            "liability_account": "2530",
            "original_principal": "50000.00",
            "apr_percent": "6.00",
            "origination_date": "2026-01-01",
            "maturity_date": "2036-01-01"
        }))
        .unwrap();
        assert_eq!(parsed.is_mortgage, None);
        assert!(parsed.notes.is_empty());
    }
}

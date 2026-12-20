use std::collections::BTreeSet;
use std::fmt;

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};

use crate::error::{ErpError, ErpResult};

/// Calendar day at the desk that recorded the action. Offsets are minutes east of UTC.
pub fn business_date(instant: chrono::DateTime<chrono::Utc>, utc_offset_minutes: Option<i16>) -> NaiveDate {
    match utc_offset_minutes.filter(|n| (-720..=840).contains(n)) {
        Some(offset) => (instant + Duration::minutes(i64::from(offset))).date_naive(),
        None => instant.with_timezone(&chrono::Local).date_naive(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FiscalPeriod {
    pub year: i32,
    /// 1..=12 for regular months, 13 for year-end adjustment postings.
    pub period: u8,
}

impl FiscalPeriod {
    pub fn new(year: i32, period: u8) -> ErpResult<Self> {
        if !(1..=13).contains(&period) {
            return Err(ErpError::Validation(format!(
                "fiscal period must be 1..=13, got {period}"
            )));
        }
        Ok(Self { year, period })
    }

    /// Extended fiscal period constructor supporting SAP balance carryforward (`0`),
    /// regular months (`1..=12`), and SAP K4/V3 special adjustment periods (`13..=16`).
    pub fn new_extended(year: i32, period: u8) -> ErpResult<Self> {
        if period > 16 {
            return Err(ErpError::Validation(format!(
                "extended fiscal period must be 0..=16, got {period}"
            )));
        }
        Ok(Self { year, period })
    }

    pub fn from_date(date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            period: date.month() as u8,
        }
    }

    pub fn key(&self) -> String {
        format!("{:04}-{:02}", self.year, self.period)
    }
}

impl fmt::Display for FiscalPeriod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.period)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodStatus {
    Open,
    SoftClosed,
    Closed,
}

impl PeriodStatus {
    fn to_kernel(self) -> bomcad_erp_kernel::period::PeriodState {
        match self {
            Self::Open => bomcad_erp_kernel::period::PeriodState::Open,
            Self::SoftClosed => bomcad_erp_kernel::period::PeriodState::SoftClosed,
            Self::Closed => bomcad_erp_kernel::period::PeriodState::Closed,
        }
    }

    fn from_kernel(state: bomcad_erp_kernel::period::PeriodState) -> Self {
        match state {
            bomcad_erp_kernel::period::PeriodState::Open => Self::Open,
            bomcad_erp_kernel::period::PeriodState::SoftClosed => Self::SoftClosed,
            bomcad_erp_kernel::period::PeriodState::Closed => Self::Closed,
        }
    }

    pub fn transition(self, requested: Self, reopening: bool) -> Self {
        Self::from_kernel(self.to_kernel().transition(requested.to_kernel(), reopening))
    }

    pub fn writable(self, can_close: bool) -> bool {
        self.to_kernel().writable(can_close)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessCalendar {
    pub id: String,
    pub workdays: BTreeSet<u32>, // ISO weekday 1=Mon..7=Sun
    pub holidays: BTreeSet<NaiveDate>,
}

#[derive(Deserialize)]
struct CalendarRules {
    seven_day_codes: Vec<String>,
    six_day_codes: Vec<String>,
    holidays: std::collections::BTreeMap<String, Vec<(u32, u32)>>,
}

static CALENDARS: std::sync::LazyLock<CalendarRules> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../calendars.json")).expect("plant calendar rules")
});

impl BusinessCalendar {
    pub fn standard_mon_fri(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            workdays: [1, 2, 3, 4, 5].into_iter().collect(),
            holidays: BTreeSet::new(),
        }
    }

    pub fn standard_6day(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            workdays: [1, 2, 3, 4, 5, 6].into_iter().collect(),
            holidays: BTreeSet::new(),
        }
    }

    pub fn standard_7day(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
            holidays: BTreeSet::new(),
        }
    }

    pub fn for_country(country_iso2: &str, year: i32) -> Self {
        let norm_country = country_iso2.trim().to_ascii_uppercase();
        let mut cal = Self::standard_mon_fri(format!("{norm_country}-{year}"));
        if let Some(days) = CALENDARS.holidays.get(&norm_country) {
            cal.holidays.extend(
                days.iter().filter_map(|&(m, d)| NaiveDate::from_ymd_opt(year, m, d)),
            );
        }
        cal
    }

    /// Resolves a plant factory calendar from `calendar_code` (e.g. `"STD"`, `"5DAY"`, `"6DAY"`,
    /// `"7DAY"`, `"US"`, `"DE"`, `"NO"`, `"MX"`, `"US-6DAY"`, `"DE-STD"`) combined with
    /// `country_iso2` and `year`.
    pub fn from_code(calendar_code: &str, country_iso2: &str, year: i32) -> Self {
        let code_upper = calendar_code.trim().to_ascii_uppercase();
        let country_upper = country_iso2.trim().to_ascii_uppercase();

        let prefix = code_upper.split(['-', '_']).next().unwrap_or_default();
        let inferred_country = if country_upper.is_empty() && CALENDARS.holidays.contains_key(prefix) {
            prefix
        } else {
            country_upper.as_str()
        };
        let matches = |codes: &[String]| codes.iter().any(|code| code_upper.contains(code.as_str()));
        let is_7day = matches(&CALENDARS.seven_day_codes);
        let is_6day = !is_7day && matches(&CALENDARS.six_day_codes);

        let cal_id = if code_upper.is_empty() {
            format!(
                "{}-{year}",
                if inferred_country.is_empty() { "STD" } else { inferred_country }
            )
        } else {
            format!("{code_upper}-{year}")
        };

        if is_7day {
            return Self::standard_7day(cal_id);
        }

        let mut cal = if inferred_country.is_empty() {
            Self::standard_mon_fri(cal_id.clone())
        } else {
            let mut c = Self::for_country(inferred_country, year);
            c.id = cal_id;
            c
        };
        if is_6day {
            cal.workdays.insert(6);
        }
        cal
    }

    pub fn is_working_day(&self, date: NaiveDate) -> bool {
        let wd = match date.weekday() {
            Weekday::Mon => 1,
            Weekday::Tue => 2,
            Weekday::Wed => 3,
            Weekday::Thu => 4,
            Weekday::Fri => 5,
            Weekday::Sat => 6,
            Weekday::Sun => 7,
        };
        self.workdays.contains(&wd) && !self.holidays.contains(&date)
    }

    pub fn add_working_days(&self, start: NaiveDate, days: i64) -> NaiveDate {
        if days == 0 {
            return start;
        }
        let step = if days > 0 { 1 } else { -1 };
        let mut remaining = days.unsigned_abs();
        let mut cur = start;
        while remaining > 0 {
            let Some(next) = cur.checked_add_signed(Duration::days(step)) else {
                break;
            };
            cur = next;
            if self.is_working_day(cur) {
                remaining -= 1;
            }
        }
        cur
    }

    pub fn sub_working_days(&self, start: NaiveDate, days: i64) -> NaiveDate {
        self.add_working_days(start, -days)
    }

    pub fn next_working_day(&self, mut date: NaiveDate) -> NaiveDate {
        while !self.is_working_day(date) {
            let Some(next) = date.succ_opt() else {
                break;
            };
            date = next;
        }
        date
    }

    pub fn working_days_between(&self, start: NaiveDate, end: NaiveDate) -> i64 {
        if start == end {
            return 0;
        }
        let sign = if end > start { 1 } else { -1 };
        let (lo, hi) = if start < end {
            (start, end)
        } else {
            (end, start)
        };
        let mut cur = lo;
        let mut count = 0i64;
        while cur < hi {
            let Some(next) = cur.succ_opt() else {
                break;
            };
            cur = next;
            if self.is_working_day(cur) {
                count += 1;
            }
        }
        count * sign
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn business_dates_follow_the_recording_desk_across_midnight() {
        let instant = "2026-12-16T01:30:00Z".parse().unwrap();
        assert_eq!(business_date(instant, Some(-360)).to_string(), "2026-12-15");
        assert_eq!(business_date(instant, Some(0)).to_string(), "2026-12-16");
        let last = "2026-12-31T18:30:00Z".parse().unwrap();
        assert_eq!(business_date(last, Some(330)).to_string(), "2027-01-01");
        assert_eq!(business_date(last, Some(900)), business_date(last, None));
    }

    #[test]
    fn fiscal_period_new_and_extended_bounds() {
        assert!(FiscalPeriod::new(2026, 0).is_err());
        assert!(FiscalPeriod::new(2026, 1).is_ok());
        assert!(FiscalPeriod::new(2026, 13).is_ok());
        assert!(FiscalPeriod::new(2026, 14).is_err());

        for p in 0..=16u8 {
            let fp = FiscalPeriod::new_extended(2026, p).expect("0..=16 valid");
            assert_eq!(fp.period, p);
        }
        assert!(FiscalPeriod::new_extended(2026, 17).is_err());
    }

    #[test]
    fn business_calendar_from_code_variants() {
        let sat = NaiveDate::from_ymd_opt(2026, 5, 16).unwrap();
        let sun = NaiveDate::from_ymd_opt(2026, 5, 17).unwrap();
        let mon = NaiveDate::from_ymd_opt(2026, 5, 18).unwrap();
        let no_const_day = NaiveDate::from_ymd_opt(2026, 5, 17).unwrap();
        let de_unity = NaiveDate::from_ymd_opt(2026, 10, 3).unwrap();
        let us_july4 = NaiveDate::from_ymd_opt(2026, 7, 4).unwrap();
        let us_jan1 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();

        let cal_us = BusinessCalendar::from_code("STD", "US", 2026);
        assert!(cal_us.is_working_day(mon));
        assert!(!cal_us.is_working_day(sat));
        assert!(!cal_us.is_working_day(us_jan1));
        assert!(!cal_us.is_working_day(us_july4));

        let cal_de = BusinessCalendar::from_code("DE", "", 2026);
        assert!(!cal_de.is_working_day(de_unity));

        let cal_no = BusinessCalendar::from_code("NO", "NO", 2026);
        assert!(cal_no.holidays.contains(&no_const_day));

        let cal_6d = BusinessCalendar::from_code("6DAY", "US", 2026);
        assert!(cal_6d.is_working_day(sat));
        assert!(!cal_6d.is_working_day(sun));
        assert!(!cal_6d.is_working_day(us_jan1));

        let cal_7d = BusinessCalendar::from_code("7DAY", "US", 2026);
        assert!(cal_7d.is_working_day(sat));
        assert!(cal_7d.is_working_day(sun));
        assert!(cal_7d.is_working_day(us_jan1));
    }
}

use std::collections::BTreeSet;
use std::fmt;

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};

use crate::error::{ErpError, ErpResult};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessCalendar {
    pub id: String,
    pub workdays: BTreeSet<u32>, // ISO weekday 1=Mon..7=Sun
    pub holidays: BTreeSet<NaiveDate>,
}

impl BusinessCalendar {
    pub fn standard_mon_fri(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            workdays: [1, 2, 3, 4, 5].into_iter().collect(),
            holidays: BTreeSet::new(),
        }
    }

    pub fn for_country(country_iso2: &str, year: i32) -> Self {
        let mut cal = Self::standard_mon_fri(format!("{country_iso2}-{year}"));
        let mut add_holiday = |m, day| {
            if let Some(date) = NaiveDate::from_ymd_opt(year, m, day) {
                cal.holidays.insert(date);
            }
        };
        match country_iso2 {
            "US" => {
                for (m, day) in [(1, 1), (7, 4), (11, 26), (12, 25)] {
                    add_holiday(m, day);
                }
            }
            "DE" => {
                for (m, day) in [(1, 1), (5, 1), (10, 3), (12, 25), (12, 26)] {
                    add_holiday(m, day);
                }
            }
            "MX" => {
                for (m, day) in [(1, 1), (5, 1), (9, 16), (12, 25)] {
                    add_holiday(m, day);
                }
            }
            _ => {}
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

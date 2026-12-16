//! A source dispatch and its receiving date use both plants' calendars.
use bomcad_erp_core::{BusinessCalendar, CompanyCode};
use bomcad_ledger::inventory_service::{LedgerServiceResult, list_all_master};
use bomcad_master::{ItemRecord, PlantRecord};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

pub struct TransferRoute {
    source: BusinessCalendar,
    destination: BusinessCalendar,
    pub transit_days: u32,
    pub customs_days: u32,
    pub preferred: bool,
}

impl TransferRoute {
    pub fn load(
        db: &TenantDb,
        company: &CompanyCode,
        part: &str,
        from: &str,
        to: &str,
        day: NaiveDate,
    ) -> LedgerServiceResult<Self> {
        let plants = list_all_master::<PlantRecord>(db, company)?;
        let items = list_all_master::<ItemRecord>(db, company)?;
        Ok(Self::new(
            &plants,
            items.iter().find(|i| i.id.as_str() == part),
            from,
            to,
            day,
        ))
    }

    pub fn new(
        plants: &[PlantRecord],
        item: Option<&ItemRecord>,
        from: &str,
        to: &str,
        day: NaiveDate,
    ) -> Self {
        let plant = |key: &str| plants.iter().find(|p| p.plant_id.as_str() == key);
        let source = plant(from);
        let destination = plant(to);
        let calendar = |plant: Option<&PlantRecord>| {
            let (code, country) = plant.map_or(("STD", ""), |p| {
                (p.calendar_code.as_str(), p.country_iso2.as_str())
            });
            Self::calendar(code, country, day)
        };
        let international = source
            .zip(destination)
            .is_some_and(|(a, b)| !a.country_iso2.eq_ignore_ascii_case(&b.country_iso2));
        let preferred = item.and_then(|i| i.plant_mrp.get(to)).filter(|cfg| {
            cfg.source_plant
                .as_ref()
                .is_some_and(|p| p.as_str() == from)
        });
        Self {
            source: calendar(source),
            destination: calendar(destination),
            transit_days: preferred.map_or(if international { 4 } else { 2 }, |cfg| {
                cfg.lead_time_days.max(1)
            }),
            customs_days: u32::from(international),
            preferred: preferred.is_some(),
        }
    }

    pub fn calendar(code: &str, country: &str, day: NaiveDate) -> BusinessCalendar {
        let mut days = BusinessCalendar::from_code(code, country, day.year());
        for year in [day.year() - 1, day.year() + 1] {
            days.holidays
                .extend(BusinessCalendar::from_code(code, country, year).holidays);
        }
        days
    }

    pub fn dispatch(&self, day: NaiveDate) -> NaiveDate {
        self.source.next_working_day(day)
    }

    pub fn arrival(&self, ship: NaiveDate) -> NaiveDate {
        self.destination.add_working_days(
            self.dispatch(ship),
            i64::from(self.transit_days) + i64::from(self.customs_days),
        )
    }

    pub fn ship_by(&self, due: NaiveDate) -> NaiveDate {
        let first_day = self.destination.sub_working_days(
            due,
            i64::from(self.transit_days) + i64::from(self.customs_days) - 1,
        );
        let date = first_day.pred_opt().unwrap_or(first_day);
        if self.source.is_working_day(date) {
            date
        } else {
            self.source.sub_working_days(date, 1)
        }
    }

    /// Only the portion already dispatched can beat today's earliest departure.
    pub fn receipts(
        &self,
        today: NaiveDate,
        due: NaiveDate,
        open: Decimal,
        in_transit: Decimal,
    ) -> impl Iterator<Item = (NaiveDate, Decimal)> {
        let earliest = self.arrival(today);
        let moving = if due < earliest {
            in_transit.clamp(Decimal::ZERO, open)
        } else {
            Decimal::ZERO
        };
        [(due.max(today), moving), (due.max(earliest), open - moving)]
            .into_iter()
            .filter(|(_, qty)| *qty > Decimal::ZERO)
    }

    pub fn delivery(
        &self,
        today: NaiveDate,
        requested: Option<NaiveDate>,
    ) -> Result<NaiveDate, String> {
        let first = self.arrival(today);
        let due = requested.unwrap_or(first);
        if due < first {
            return Err(format!(
                "The earliest arrival is {first} if the source ships on {}.",
                self.dispatch(today)
            ));
        }
        if !self.destination.is_working_day(due) {
            return Err(format!(
                "The receiving plant is closed on {due}. Choose {} or another working day.",
                self.destination.next_working_day(due)
            ));
        }
        Ok(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(date: &str) -> NaiveDate {
        date.parse().unwrap()
    }

    #[test]
    fn transfer_includes_customs_and_uses_the_shipping_and_receiving_calendars() {
        let route = TransferRoute {
            source: BusinessCalendar::standard_7day("dispatch"),
            destination: BusinessCalendar::for_country("US", 2026),
            transit_days: 7,
            customs_days: 1,
            preferred: true,
        };
        let today = day("2026-12-15");
        let first = day("2026-12-28");
        assert_eq!(route.arrival(today), first);
        assert_eq!(route.ship_by(first), today);
        assert!(route.delivery(today, Some(day("2026-12-24"))).is_err());
        let sunday = day("2026-12-20");
        assert_eq!(route.ship_by(route.arrival(sunday)), sunday);
        assert_eq!(
            route
                .receipts(today, day("2026-12-17"), 13.into(), 3.into())
                .collect::<Vec<_>>(),
            vec![(day("2026-12-17"), 3.into()), (first, 10.into())],
        );
    }
}

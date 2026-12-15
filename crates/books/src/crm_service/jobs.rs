use super::*;
use bomcad_erp_core::Currency;
use bomcad_issues::{IssueEngine, LinkedEntityKind, LinkedIssue};
use bomcad_platform_db::TenantDb;
use chrono::NaiveTime;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appointment {
    pub start_time: Option<NaiveTime>,
    pub project_key: Option<String>,
    pub name: String,
    /// The price agreed for this visit survives rate changes on the route.
    pub lines: Vec<RouteLineItem>,
}

#[derive(Debug, Deserialize)]
pub struct VisitSeries {
    cadence: RouteCadence,
    count: u8,
}

fn dates(first: NaiveDate, repeat: Option<VisitSeries>) -> ErpResult<Vec<NaiveDate>> {
    let Some(series) = repeat else {
        return Ok(vec![first]);
    };
    if !(2..=52).contains(&series.count) || series.cadence == RouteCadence::Once {
        return Err(ErpError::Validation(
            "Choose between 2 and 52 visits.".into(),
        ));
    }
    (0..series.count)
        .map(|index| {
            match series.cadence {
                RouteCadence::Weekly => {
                    first.checked_add_days(chrono::Days::new(7 * u64::from(index)))
                }
                RouteCadence::Biweekly => {
                    first.checked_add_days(chrono::Days::new(14 * u64::from(index)))
                }
                RouteCadence::Monthly => {
                    first.checked_add_months(chrono::Months::new(u32::from(index)))
                }
                RouteCadence::Once => None,
            }
            .ok_or_else(|| {
                ErpError::Validation("Choose a shorter series or an earlier start.".into())
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct ScheduleVisit {
    pub visit_date: NaiveDate,
    pub repeat: Option<VisitSeries>,
    pub start_time: Option<NaiveTime>,
    pub project_key: Option<String>,
    pub crew_id: Option<String>,
    pub notes: Option<String>,
    #[serde(flatten)]
    pub source: JobSource,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum JobSource {
    Route {
        route_id: String,
    },
    Job {
        name: String,
        #[serde(deserialize_with = "de_decimal_flex")]
        price: Decimal,
        #[serde(default)]
        taxable: bool,
        customer_id: Option<String>,
        property_id: Option<String>,
        customer: Option<String>,
        location: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
pub struct CompleteVisit {
    pub visit_id: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Serialize)]
pub struct Job {
    pub visit: RouteVisit,
    pub name: String,
    pub customer: String,
    pub location: String,
    pub terms_days: u16,
    pub currency: Currency,
    pub lines: Vec<JobCharge>,
    pub subtotal: Decimal,
    pub tax_amount: Decimal,
    pub total: Decimal,
    pub issues: Vec<LinkedIssue>,
}

#[derive(Debug, Serialize)]
pub struct JobCharge {
    pub description: String,
    pub quantity: Decimal,
    pub unit_price: Decimal,
    pub amount: Decimal,
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub fn schedule_visit(ws: &BooksWorkspace, req: ScheduleVisit) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "schedule visit")?;
    let visit_dates = dates(req.visit_date, req.repeat)?;
    let project_key = clean(req.project_key);
    if let Some(key) = &project_key {
        let db = ws.tenant_db().ok_or_else(|| {
            ErpError::Validation("Choose a project in your team workspace.".into())
        })?;
        let project = IssueEngine::get_project(db, &actor, key)?;
        if project.company != *ws.company() || project.archived {
            return Err(ErpError::Validation(
                "Choose an active project for this company.".into(),
            ));
        }
    }
    let visits = list_route_visits(ws)?;
    let number = visits
        .iter()
        .filter_map(|v| v.visit_id.parse::<u64>().ok())
        .max()
        .unwrap_or(100)
        .checked_add(1)
        .ok_or_else(|| ErpError::Validation("No job numbers available.".into()))?;
    let visit_id = number.to_string();
    let crew = clean(req.crew_id);
    let mut customer_to_sync = None;
    let mut events = Vec::new();
    let route = match req.source {
        JobSource::Route { route_id } => {
            let route = list_recurring_routes(ws)?
                .into_iter()
                .find(|r| r.route_id == route_id && r.active)
                .ok_or_else(|| ErpError::Validation("Choose an active job or route.".into()))?;
            route
        }
        JobSource::Job {
            name,
            price,
            taxable,
            customer_id,
            property_id,
            customer,
            location,
        } => {
            let (customer, property_id) = if let Some(id) = clean(customer_id) {
                let customer = list_service_customers(ws)?
                    .into_iter()
                    .find(|c| c.customer_id == id && c.active)
                    .ok_or_else(|| ErpError::Validation("Choose an active customer.".into()))?;
                let property = clean(property_id)
                    .ok_or_else(|| ErpError::Validation("Choose a service location.".into()))?;
                (customer, property)
            } else {
                let customer = clean(customer)
                    .ok_or_else(|| ErpError::Validation("Enter the customer's name.".into()))?;
                let location = clean(location).unwrap_or_else(|| customer.clone());
                let property_id = format!("SITE-{number}");
                let request = serde_json::from_value(serde_json::json!({
                    "customer_id": format!("CUST-JOB-{number}"), "name": customer,
                    "properties": [{ "property_id": property_id, "label": location }]
                }))?;
                let (customer, event) = prepare_customer(ws, request, &actor.id)?;
                customer_to_sync = Some(customer.clone());
                events.push(event);
                (customer, property_id)
            };
            let request = UpsertRecurringRouteRequest {
                route_id: format!("JOB-{number}"),
                name,
                price,
                taxable,
                cadence: RouteCadence::Once,
                customer_id: customer.customer_id.clone(),
                property_id,
                assigned_crew_id: crew.clone(),
                start_date: req.visit_date,
                next_due_date: None,
                end_date: None,
                day_of_week: req.visit_date.weekday().number_from_monday() as u8,
                line_items: Vec::new(),
                revenue_account: None,
                active: true,
                sign_off: req.sign_off,
            };
            let (route, event) = prepare_route(ws, request, &customer, &actor.id)?;
            events.push(event);
            route
        }
    };
    let visit = RouteVisit {
        appointment: Some(Appointment {
            start_time: req.start_time,
            project_key,
            name: route.name,
            lines: route.line_items,
        }),
        visit_id,
        route_id: route.route_id,
        customer_id: route.customer_id,
        property_id: route.property_id,
        visit_date: req.visit_date,
        status: VisitStatus::Scheduled,
        crew_id: crew.or(route.assigned_crew_id),
        crew_headcount: 1,
        duration_minutes: 0,
        mileage: Decimal::ZERO,
        add_on_lines: Vec::new(),
        chemical_applications: Vec::new(),
        photos: Vec::new(),
        notes: clean(req.notes),
        billed_invoice_id: None,
        billed_invoice_date: None,
        batch_id: None,
    };
    for (index, day) in visit_dates.into_iter().enumerate() {
        let mut item = visit.clone();
        item.visit_date = day;
        item.visit_id = number
            .checked_add(index as u64)
            .ok_or_else(|| ErpError::Validation("No job numbers available.".into()))?
            .to_string();
        check_slot(&visits, &item)?;
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            &item.visit_id,
            "books.route_visit_scheduled",
            serde_json::to_value(&item)?,
        ));
    }
    let expected: Vec<_> = events
        .iter()
        .map(|e| (e.aggregate_type.as_str(), e.aggregate_id.as_str(), 0))
        .collect();
    ws.store().append_expected_all(&expected, &events)?;
    if let Some(customer) = customer_to_sync {
        sync_service_customer_to_master(ws, &customer);
    }
    Ok(visit)
}

fn check_slot(others: &[RouteVisit], visit: &RouteVisit) -> ErpResult<()> {
    let time = visit.appointment.as_ref().and_then(|a| a.start_time);
    for other in others {
        if other.status != VisitStatus::Scheduled
            || other.visit_date != visit.visit_date
            || other.appointment.as_ref().and_then(|a| a.start_time) != time
        {
            continue;
        }
        let same_crew = visit
            .crew_id
            .as_ref()
            .zip(other.crew_id.as_ref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        if other.route_id == visit.route_id || (time.is_some() && same_crew) {
            return Err(ErpError::Validation(format!(
                "Job {} already occupies that slot on {}. Choose another time or crew.",
                other.visit_id, other.visit_date
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct MoveVisits {
    pub visit_ids: Vec<String>,
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

pub fn move_visits(ws: &BooksWorkspace, req: MoveVisits) -> ErpResult<Vec<RouteVisit>> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "move visits")?;
    let (mut visits, versions) = visit_snapshot(ws)?;
    let ids = req.visit_ids.into_iter().collect::<BTreeSet<_>>();
    if ids.is_empty() || req.from == req.to {
        return Err(ErpError::Validation(
            "Select visits and a different date.".into(),
        ));
    }
    let mut moved = Vec::new();
    let mut events = Vec::new();
    for id in &ids {
        let pos = visits
            .iter()
            .position(|v| {
                &v.visit_id == id && v.visit_date == req.from && v.status == VisitStatus::Scheduled
            })
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "Job {id} is no longer on that day's schedule. Refresh the calendar."
                ))
            })?;
        let mut visit = visits.swap_remove(pos);
        visit.visit_date = req.to;
        check_slot(&visits, &visit)?;
        check_slot(&moved, &visit)?;
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            id,
            "books.route_visit_moved",
            serde_json::to_value(req.to)?,
        ));
        moved.push(visit);
    }
    let expected: Vec<_> = ids
        .iter()
        .map(|id| ("books_route_visit", id.as_str(), versions[id]))
        .collect();
    ws.store().append_expected_all(&expected, &events)?;
    Ok(moved)
}

pub fn complete_visit(ws: &BooksWorkspace, req: CompleteVisit) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "complete visit")?;
    let mut visit = list_route_visits(ws)?
        .into_iter()
        .find(|v| v.visit_id == req.visit_id)
        .ok_or_else(|| ErpError::NotFound("This visit could not be found.".into()))?;
    if visit.status == VisitStatus::Completed {
        return Ok(visit);
    }
    if visit.status != VisitStatus::Scheduled {
        return Err(ErpError::Validation(
            "Only scheduled visits can be completed.".into(),
        ));
    }
    let event = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        &visit.visit_id,
        "books.route_visit_completed",
        serde_json::json!({ "visit_id": visit.visit_id }),
    );
    if let Some(db) = ws.tenant_db() {
        db.with_writer_tx(|tx| {
            let linked = IssueEngine::issues_for_records(
                tx,
                ws.company(),
                LinkedEntityKind::ServiceVisit,
                Some(&visit.visit_id),
            )?;
            if let Some(blocker) = linked.values().flatten().find(|i| i.open) {
                return Err(ErpError::Validation(format!(
                    "Resolve {} ({}) before completing this visit.",
                    blocker.key, blocker.title
                )));
            }
            let completed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE aggregate_type = 'books_route_visit'
                 AND aggregate_id = ?1 AND event_type = 'books.route_visit_completed')",
                [&visit.visit_id],
                |row| row.get(0),
            )?;
            if !completed {
                TenantDb::append_events_in_tx(tx, &[event])?;
            }
            Ok(())
        })?;
    } else {
        ws.store().append(&[event])?;
    }
    visit.status = VisitStatus::Completed;
    Ok(visit)
}

pub fn list_jobs(ws: &BooksWorkspace) -> ErpResult<Vec<Job>> {
    let customers: BTreeMap<_, _> = list_service_customers(ws)?
        .into_iter()
        .map(|c| (c.customer_id.clone(), c))
        .collect();
    let routes: BTreeMap<_, _> = list_recurring_routes(ws)?
        .into_iter()
        .map(|r| (r.route_id.clone(), r))
        .collect();
    let mut linked = if let Some(db) = ws.tenant_db() {
        db.with_reader(|conn| {
            IssueEngine::issues_for_records(
                conn,
                ws.company(),
                LinkedEntityKind::ServiceVisit,
                None,
            )
        })?
    } else {
        BTreeMap::new()
    };
    let mut jobs = Vec::new();
    let currency = ws.currency();
    for visit in list_route_visits(ws)? {
        let Some(customer) = customers.get(&visit.customer_id) else {
            continue;
        };
        let Some(route) = routes.get(&visit.route_id) else {
            continue;
        };
        let site = customer
            .properties
            .iter()
            .find(|p| p.property_id == visit.property_id);
        let name = visit
            .appointment
            .as_ref()
            .map_or_else(|| route.name.clone(), |a| a.name.clone());
        let (_, rate, _) = resolve_tax_zone_rate(customer, site, &BTreeMap::new());
        let mut subtotal = Decimal::ZERO;
        let mut taxable = Decimal::ZERO;
        let mut lines = Vec::new();
        for line in visit_charges(&visit, route) {
            let amount = round_ccy(line.quantity * line.unit_price, currency);
            subtotal += amount;
            if line.taxable {
                taxable += amount;
            }
            lines.push(JobCharge {
                description: line.description,
                quantity: line.quantity,
                unit_price: line.unit_price,
                amount,
            });
        }
        let tax_amount = round_ccy(taxable * rate, currency);
        jobs.push(Job {
            name,
            customer: customer.name.clone(),
            terms_days: customer.payment_terms_days,
            location: site
                .map(|p| p.label.clone())
                .filter(|s| s != &customer.name)
                .unwrap_or_default(),
            subtotal,
            tax_amount,
            total: subtotal + tax_amount,
            currency,
            lines,
            issues: linked.remove(&visit.visit_id).unwrap_or_default(),
            visit,
        });
    }
    jobs.sort_by_key(|job| {
        let visit = &job.visit;
        let scheduled = visit.status == VisitStatus::Scheduled;
        let days = visit.visit_date.num_days_from_ce();
        (
            !scheduled,
            if scheduled { days } else { -days },
            visit
                .appointment
                .as_ref()
                .and_then(|a| a.start_time)
                .is_none(),
            visit.appointment.as_ref().and_then(|a| a.start_time),
        )
    });
    Ok(jobs)
}

pub(super) fn visit_charges<'a>(
    visit: &'a RouteVisit,
    route: &'a RecurringRoute,
) -> impl Iterator<Item = VisitAddOnLine> + 'a {
    let items = visit
        .appointment
        .as_ref()
        .map_or(&route.line_items, |a| &a.lines);
    items
        .iter()
        .map(|item| VisitAddOnLine {
            description: item.description.clone(),
            quantity: item.quantity,
            unit_price: item.unit_price,
            taxable: item.taxable,
        })
        .chain(visit.add_on_lines.iter().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_series_keeps_the_original_day_after_a_short_month() {
        let days = dates(
            NaiveDate::from_ymd_opt(2028, 1, 31).unwrap(),
            Some(VisitSeries {
                cadence: RouteCadence::Monthly,
                count: 3,
            }),
        )
        .unwrap();
        assert_eq!(
            days.iter().map(|day| day.day()).collect::<Vec<_>>(),
            [31, 29, 31]
        );
    }

    #[test]
    fn repeated_visits_have_a_finite_end() {
        let first = NaiveDate::from_ymd_opt(2028, 12, 31).unwrap();
        let every_other_week = |count| {
            dates(
                first,
                Some(VisitSeries {
                    cadence: RouteCadence::Biweekly,
                    count,
                }),
            )
        };
        assert_eq!((every_other_week(4).unwrap()[3] - first).num_days(), 42);
        assert!(every_other_week(0).is_err());
        assert!(every_other_week(53).is_err());
    }
}

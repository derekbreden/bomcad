mod callbacks;
pub use callbacks::*;
mod season;
pub use season::*;

use super::*;
use bomcad_erp_core::{CompanyCode, Currency};
use bomcad_issues::{IssueEngine, LinkedEntityKind, LinkedIssue};
use bomcad_master::{ItemKind, ItemRecord, MasterStore, SalesOrderRecord, SalesOrderStatus};
use bomcad_platform_db::TenantDb;
use chrono::NaiveTime;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesVisitLine {
    pub order_id: String,
    pub line_no: u32,
    pub unit: Unit,
}

impl RouteVisit {
    pub fn sales_line(&self) -> Option<&SalesVisitLine> {
        self.appointment.as_ref()?.sales_line.as_ref()
    }
}

pub fn order_visits(
    store: &dyn EventStore,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, BTreeMap<u32, RouteVisit>>> {
    let mut orders = BTreeMap::<String, BTreeMap<u32, RouteVisit>>::new();
    for visit in visits_for_company(store, company)?.0 {
        if let Some(line) = visit.sales_line() {
            orders
                .entry(line.order_id.clone())
                .or_default()
                .insert(line.line_no, visit);
        }
    }
    Ok(orders)
}

pub fn cancel_order_appointments(
    store: &dyn EventStore,
    order: &SalesOrderRecord,
    actor_id: &str,
) -> ErpResult<Vec<(EventEnvelope, u64)>> {
    let mut changes = Vec::new();
    if !order.lines.iter().any(|l| l.service_visit().is_some()) {
        return Ok(changes);
    }
    let (visits, versions) = visits_for_company(store, &order.company)?;
    for line in &order.lines {
        let Some(id) = line.service_visit() else {
            continue;
        };
        let visit = visits
            .iter()
            .find(|v| {
                v.visit_id == id
                    && v.sales_line().is_some_and(|sold| {
                        sold.order_id == order.id && sold.line_no == line.line_no
                    })
            })
            .ok_or_else(|| {
                ErpError::Validation(format!("Review the appointment for line {}.", line.line_no))
            })?;
        if visit.status != VisitStatus::Scheduled {
            return Err(ErpError::Validation(format!(
                "Job {id} is already complete. Record the delivery before adjusting the bill."
            )));
        }
        let event = EventEnvelope::new(
            order.company.clone(),
            None,
            actor_id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            id,
            "books.route_visit_cancelled",
            serde_json::json!({"order_id":order.id,"line_no":line.line_no}),
        );
        changes.push((event, versions[id]));
    }
    Ok(changes)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appointment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_visit: Option<ReturnVisit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreement: Option<VisitAgreement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_line: Option<SalesVisitLine>,
    pub start_time: Option<NaiveTime>,
    pub project_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_instructions: Option<String>,
    pub name: String,
    /// The price agreed for this visit survives rate changes on the route.
    pub lines: Vec<RouteLineItem>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct VisitSeries {
    pub cadence: RouteCadence,
    pub count: u8,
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
    pub sales_line: Option<SalesVisitLine>,
    pub visit_date: NaiveDate,
    pub repeat: Option<VisitSeries>,
    pub start_time: Option<NaiveTime>,
    pub project_key: Option<String>,
    pub crew_id: Option<String>,
    pub crew_instructions: Option<String>,
    pub notes: Option<String>,
    #[serde(flatten)]
    pub source: JobSource,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum JobSource {
    ReturnVisit {
        original: String,
        ticket_key: String,
        ticket_version: u64,
    },
    Route {
        route_id: String,
    },
    Job {
        name: String,
        #[serde(deserialize_with = "de_decimal_flex")]
        price: Decimal,
        #[serde(default)]
        taxable: bool,
        #[serde(default = "default_terms_days")]
        payment_terms_days: u16,
        customer_id: Option<String>,
        property_id: Option<String>,
        customer: Option<String>,
        phone: Option<String>,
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
    pub revision: u64,
    pub visit: RouteVisit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew_key: Option<&'static str>,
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

fn same_name(a: &str, b: &str) -> bool {
    field::service_key(a) == field::service_key(b)
}

struct Booking {
    order: bomcad_master::StoredEntity<SalesOrderRecord>,
    work: RouteLineItem,
}

fn sold_work(
    ws: &BooksWorkspace,
    req: &ScheduleVisit,
    visit_id: &str,
) -> ErpResult<Option<Booking>> {
    let Some(sale) = &req.sales_line else {
        return Ok(None);
    };
    let JobSource::Job {
        customer_id: Some(customer),
        price,
        ..
    } = &req.source
    else {
        return Err(ErpError::Validation(
            "Choose the customer on the order.".into(),
        ));
    };
    if req.repeat.is_some() {
        return Err(ErpError::Validation("Book this order line once.".into()));
    }
    let db = ws
        .tenant_db()
        .ok_or_else(|| ErpError::Validation("Open the company that owns the order.".into()))?;
    db.with_reader(|conn| {
        let mut stored = MasterStore::get::<SalesOrderRecord>(conn, &sale.order_id)?
            .filter(|row| {
                let s = &row.data;
                row.status != "archived"
                    && &s.company == ws.company()
                    && s.currency == ws.currency()
                    && s.customer_id.as_str() == customer
                    && matches!(
                        s.status,
                        SalesOrderStatus::Confirmed
                            | SalesOrderStatus::InProduction
                            | SalesOrderStatus::PartiallyShipped
                    )
            })
            .ok_or_else(|| {
                ErpError::Validation("Choose an open order for this customer and currency.".into())
            })?;
        let order = &mut stored.data;
        let line = order
            .lines
            .iter_mut()
            .find(|l| {
                l.line_no == sale.line_no && l.unit == sale.unit && l.qty_ordered > l.qty_shipped
            })
            .ok_or_else(|| ErpError::Validation("Choose an undelivered service line.".into()))?;
        let quantity = line.qty_ordered - line.qty_shipped;
        if !MasterStore::get::<ItemRecord>(conn, line.item_id.as_str())?.is_some_and(|item| {
            item.data.company == order.company
                && item.data.kind == ItemKind::Service
                && item.data.base_unit == line.unit
        }) || line.unit_price < Decimal::ZERO
            || line.unit_price.checked_mul(quantity).is_none_or(|total| {
                round_ccy(total, order.currency) != round_ccy(*price, order.currency)
            })
        {
            return Err(ErpError::Validation(
                "Review the service and price on the order before booking.".into(),
            ));
        }
        if let Some(id) = line.service_visit() {
            return Err(ErpError::Validation(format!(
                "This work is already on job {id}. Open the job to change its date or crew."
            )));
        }
        let fields = line
            .configuration_json
            .get_or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .ok_or_else(|| ErpError::Validation("Check the order line configuration.".into()))?;
        fields.insert("service_visit_id".into(), serde_json::json!(visit_id));
        let work = RouteLineItem {
            description: line.description.clone(),
            quantity,
            unit_price: line.unit_price,
            taxable: false,
            revenue_account: None,
        };
        Ok(Some(Booking {
            order: stored,
            work,
        }))
    })
}

pub fn schedule_visit(ws: &BooksWorkspace, req: ScheduleVisit) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "schedule visit")?;
    let visits = list_route_visits(ws)?;
    let number = visits
        .iter()
        .filter_map(|v| v.visit_id.parse::<u64>().ok())
        .max()
        .unwrap_or(100)
        .checked_add(1)
        .ok_or_else(|| ErpError::Validation("No job numbers available.".into()))?;
    let visit_id = number.to_string();
    let (work, order) = match sold_work(ws, &req, &visit_id)? {
        Some(booking) => (Some(booking.work), Some(booking.order)),
        None => (None, None),
    };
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
    let crew = clean(req.crew_id);
    let mut changed_account = None;
    let mut events = Vec::new();
    let mut callback = None;
    let mut service_location = None;
    let route = match req.source {
        JobSource::ReturnVisit { original, ticket_key, ticket_version } => {
            let previous = visits.iter().find(|v| {
                v.visit_id == original && v.status == VisitStatus::Completed && v.return_visit().is_none()
            }).ok_or_else(|| ErpError::Validation("Choose the original completed job.".into()))?;
            if req.repeat.is_some() || project_key.is_some() {
                return Err(ErpError::Validation("Schedule one return from its support ticket.".into()));
            }
            service_location.clone_from(&previous.service_location);
            callback = Some((ReturnVisit { original, ticket_key }, ticket_version));
            return_route(ws, previous)?
        }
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
            payment_terms_days,
            customer_id,
            property_id,
            customer,
            phone,
            location,
        } => {
            let mut accounts = customer_accounts(ws)?;
            let site = format!("SITE-{number}");
            let (customer, property_id) = if let Some(id) = clean(customer_id) {
                let mut account = accounts
                    .remove(&id)
                    .filter(|entry| entry.customer.active)
                    .ok_or_else(|| ErpError::Validation("Choose an active customer.".into()))?;
                let existing = clean(property_id);
                let label = clean(location);
                let saved = account
                    .customer
                    .properties
                    .iter()
                    .find(|p| match &existing {
                        Some(site) => site == &p.property_id,
                        None => label
                            .as_ref()
                            .is_some_and(|value| same_name(value, &p.label)),
                    });
                if let Some(property) = saved {
                    let id = property.property_id.clone();
                    (account.customer, id)
                } else {
                    if existing.is_some()
                        || label.is_none() && !account.customer.properties.is_empty()
                    {
                        return Err(ErpError::Validation(
                            "Choose a service location or enter a new one.".into(),
                        ));
                    }
                    let mut property_id = site;
                    while account
                        .customer
                        .properties
                        .iter()
                        .any(|p| p.property_id == property_id)
                    {
                        property_id.push('A');
                    }
                    account.customer.properties.push(ServiceProperty {
                        property_id: property_id.clone(),
                        label: label.unwrap_or_else(|| account.customer.name.clone()),
                        ..Default::default()
                    });
                    events.push(customer_event(ws, &account.customer, &actor.id)?);
                    changed_account = Some((
                        account.customer.clone(),
                        account.event_count,
                        account.master_version,
                    ));
                    (account.customer, property_id)
                }
            } else {
                let customer = clean(customer)
                    .ok_or_else(|| ErpError::Validation("Enter the customer's name.".into()))?;
                if accounts.values().any(|entry| {
                    entry.customer.active && same_name(&entry.customer.name, &customer)
                }) {
                    return Err(ErpError::Validation(format!(
                        "Choose {customer} from your existing customers."
                    )));
                }
                let location = clean(location).unwrap_or_else(|| customer.clone());
                let request = serde_json::from_value(serde_json::json!({
                    "customer_id": format!("CUST-JOB-{number}"), "name": customer,
                    "payment_terms_days": payment_terms_days, "phone": clean(phone),
                    "properties": [{ "property_id": site, "label": location }]
                }))?;
                let (customer, event) = prepare_customer(ws, request, &actor.id)?;
                changed_account = Some((customer.clone(), 0, 0));
                events.push(event);
                (customer, site)
            };
            let request = UpsertRecurringRouteRequest {
                route_id: format!("JOB-{number}"),
                name: work.as_ref().map_or(name, |w| w.description.clone()),
                price: if work.is_some() { Decimal::ZERO } else { price },
                taxable: taxable && work.is_none(),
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
                active: work.is_none(),
                sign_off: req.sign_off,
            };
            let (route, event) = prepare_route(ws, request, &customer, &actor.id)?;
            events.push(event);
            route
        }
    };
    let visit = RouteVisit {
        appointment: Some(Appointment {
            return_visit: callback.as_ref().map(|(reference, _)| reference.clone()),
            agreement: req.repeat.map(|repeat| VisitAgreement {
                id: visit_id.clone(),
                position: 1,
                count: repeat.count,
                cadence: repeat.cadence,
                original_date: req.visit_date,
                changes: Vec::new(),
            }),
            start_time: req.start_time,
            project_key,
            crew_instructions: clean(req.crew_instructions),
            name: route.name,
            lines: work.map_or(route.line_items, |w| vec![w]),
            sales_line: req.sales_line,
        }),
        visit_id,
        route_id: route.route_id,
        customer_id: route.customer_id,
        property_id: route.property_id,
        visit_date: req.visit_date,
        service_location,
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
        if let Some(agreement) = item.appointment.as_mut().and_then(|a| a.agreement.as_mut()) {
            agreement.position = (index + 1) as u8;
            agreement.original_date = day;
        }
        item.visit_id = number
            .checked_add(index as u64)
            .ok_or_else(|| ErpError::Validation("No job numbers available.".into()))?
            .to_string();
        item.check_return_date(&visits)?;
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
        .map(|e| {
            let count = if e.aggregate_type == "books_service_customer" {
                changed_account.as_ref().map_or(0, |(_, count, _)| *count)
            } else {
                0
            };
            (e.aggregate_type.as_str(), e.aggregate_id.as_str(), count)
        })
        .collect();
    let account = changed_account
        .as_ref()
        .map(|(customer, _, version)| (customer, Some(*version)));
    if let Some((reference, version)) = callback {
        ws.tenant_db().ok_or_else(|| ErpError::Validation("Choose a ticket in your team workspace.".into()))?
            .with_writer_tx(|tx| {
                IssueEngine::record_return(tx, &actor, ws.company(), &reference.ticket_key,
                    &reference.original, &visit.visit_id, bomcad_issues::ReturnAction::Schedule(version))?;
                TenantDb::append_expected_in_tx(tx, &expected, &events)?;
                Ok(())
            })?;
    } else {
        save_service(ws, account, order.as_ref(), &expected, &events)?;
    }
    Ok(visit)
}

fn check_slot(others: &[RouteVisit], visit: &RouteVisit) -> ErpResult<()> {
    let time = visit.appointment.as_ref().and_then(|a| a.start_time);
    for other in others {
        if !matches!(
            other.status,
            VisitStatus::Scheduled | VisitStatus::Completed
        ) || other.visit_date != visit.visit_date
        {
            continue;
        }
        let other_time = other.appointment.as_ref().and_then(|a| a.start_time);
        let same_job = other.route_id == visit.route_id
            || (other.customer_id == visit.customer_id
                && other.property_id == visit.property_id
                && other
                    .appointment
                    .as_ref()
                    .zip(visit.appointment.as_ref())
                    .is_some_and(|(a, b)| same_name(&a.name, &b.name)));
        if same_job && (time.is_none() || time == other_time) {
            return Err(ErpError::Validation(format!(
                "Job {} already has this visit on {}. Choose a different date or start time.",
                other.visit_id, other.visit_date
            )));
        }
        let same_crew = visit
            .crew_id
            .as_ref()
            .zip(other.crew_id.as_ref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        if let Some(time) = time
            && Some(time) == other_time
            && same_crew
        {
            return Err(ErpError::Validation(format!(
                "{} is already booked at {} on {} for {} (job {}). Choose another time or crew for {} (job {}).",
                visit.crew_id.as_deref().unwrap_or_default(),
                time.format("%-I:%M %p"),
                other.visit_date,
                other
                    .appointment
                    .as_ref()
                    .map_or("another visit", |a| a.name.as_str()),
                other.visit_id,
                visit
                    .appointment
                    .as_ref()
                    .map_or("this visit", |a| a.name.as_str()),
                visit.visit_id,
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct VisitAssignment {
    pub crew_id: Option<String>,
    pub start_time: Option<NaiveTime>,
    pub crew_instructions: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SelectedVisit {
    pub visit_id: String,
    pub revision: u64,
}

fn selected_visits(
    ws: &BooksWorkspace,
    selection: &[SelectedVisit],
) -> ErpResult<(Vec<RouteVisit>, Vec<RouteVisit>)> {
    let ids: BTreeSet<_> = selection.iter().map(|v| v.visit_id.as_str()).collect();
    if ids.is_empty() || ids.len() != selection.len() {
        return Err(ErpError::Validation("Select each visit once.".into()));
    }
    let (visits, versions) = visit_snapshot(ws)?;
    let (picked, remaining): (Vec<_>, Vec<_>) = visits
        .into_iter()
        .partition(|visit| ids.contains(visit.visit_id.as_str()));
    if picked.len() != ids.len()
        || selection.iter().any(|v| versions.get(&v.visit_id) != Some(&v.revision))
    {
        return Err(ErpError::Validation(
            "A visit changed. Review the current date, time and crew before trying again.".into(),
        ));
    }
    Ok((picked, remaining))
}

fn save_selected_visits(
    ws: &BooksWorkspace,
    selection: &[SelectedVisit],
    events: &[EventEnvelope],
) -> ErpResult<()> {
    let expected: Vec<_> = selection
        .iter()
        .map(|v| ("books_route_visit", v.visit_id.as_str(), v.revision))
        .collect();
    ws.store().append_expected_all(&expected, events)?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct MoveVisits {
    pub assignment: Option<VisitAssignment>,
    pub visits: Vec<SelectedVisit>,
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

pub fn move_visits(ws: &BooksWorkspace, req: MoveVisits) -> ErpResult<Vec<RouteVisit>> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "move visits")?;
    let (selected, visits) = selected_visits(ws, &req.visits)?;
    if req.assignment.is_some() && selected.len() != 1 {
        return Err(ErpError::Validation(
            "Choose one visit to change the time or crew.".into(),
        ));
    }
    if req.from == req.to && req.assignment.is_none() {
        return Err(ErpError::Validation(
            "Select visits and a different date.".into(),
        ));
    }
    let mut moved = Vec::new();
    let mut events = Vec::new();
    for mut visit in selected {
        if visit.visit_date != req.from || visit.status != VisitStatus::Scheduled {
            return Err(ErpError::Validation(format!(
                "Job {} is no longer on that day's schedule. Refresh the calendar.",
                visit.visit_id
            )));
        }
        visit.visit_date = req.to;
        if let Some(assignment) = &req.assignment {
            let appointment = visit.appointment.as_mut().ok_or_else(|| {
                ErpError::Validation(
                    "Choose a scheduled appointment to change its time or crew.".into(),
                )
            })?;
            appointment.start_time = assignment.start_time;
            if assignment.crew_instructions.is_some() {
                appointment.crew_instructions = clean(assignment.crew_instructions.clone());
            }
            visit.crew_id = clean(assignment.crew_id.clone());
        }
        visit.check_return_date(&visits)?;
        check_slot(&visits, &visit)?;
        check_slot(&moved, &visit)?;
        let (event, payload) = if req.assignment.is_some() {
            ("books.route_visit_details", serde_json::to_value(&visit)?)
        } else {
            ("books.route_visit_moved", serde_json::to_value(req.to)?)
        };
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            &visit.visit_id,
            event,
            payload,
        ));
        moved.push(visit);
    }
    save_selected_visits(ws, &req.visits, &events)?;
    Ok(moved)
}

pub(super) fn check_completion_date(date: NaiveDate) -> ErpResult<()> {
    if date > chrono::Local::now().date_naive() {
        return Err(ErpError::Validation(
            "This visit is in the future. If the crew went early, change the visit date first."
                .into(),
        ));
    }
    Ok(())
}

pub fn complete_visit(ws: &BooksWorkspace, req: CompleteVisit) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "complete visit")?;
    let (visits, versions) = visit_snapshot(ws)?;
    let mut visit = visits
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
    check_completion_date(visit.visit_date)?;
    if visit.service_location.is_none() {
        visit.service_location = Some(service_location(ws, &visit.customer_id, &visit.property_id)?);
    }
    let expected = [(
        "books_route_visit",
        visit.visit_id.as_str(),
        versions[&visit.visit_id],
    )];
    let event = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        &visit.visit_id,
        "books.route_visit_completed",
        serde_json::json!({ "visit_id": visit.visit_id, "service_location": visit.service_location }),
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
            if let Some(reference) = visit.return_visit() {
                IssueEngine::record_return(tx, &actor, ws.company(), &reference.ticket_key,
                    &reference.original, &visit.visit_id, bomcad_issues::ReturnAction::Complete)?;
            }
            TenantDb::append_expected_in_tx(tx, &expected, &[event])?;
            Ok(())
        })?;
    } else {
        ws.store().append_expected_all(&expected, &[event])?;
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
    let (visits, versions) = visit_snapshot(ws)?;
    let sparkline_sample = visits
        .iter()
        .any(|visit| visit.crew_id.as_deref() == Some("CREW-NORTH"))
        && ws
            .store()
            .query(&EventFilter {
                company: Some(ws.company().clone()),
                aggregate_type: Some("company".into()),
                aggregate_id: Some(ws.company().to_string()),
                event_type: Some("company.created".into()),
                limit: Some(1),
                ..EventFilter::default()
            })?
            .first()
            .is_some_and(|event| {
                event.payload["sample_workspace"].as_str() == Some("local_service")
            });
    for visit in visits {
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
            revision: versions[&visit.visit_id],
            crew_key: (sparkline_sample && visit.crew_id.as_deref() == Some("CREW-NORTH"))
                .then_some("North crew"),
            name,
            customer: customer.name.clone(),
            terms_days: customer.payment_terms_days,
            location: visit
                .service_location
                .clone()
                .unwrap_or_else(|| customer.service_location(&visit.property_id)),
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

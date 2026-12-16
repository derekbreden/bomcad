use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRouteVisitRequest {
    pub visit_id: String,
    /// A distinct queue entry for each addition to an existing booked or completed visit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_entry_id: Option<String>,
    pub route_id: String,
    pub visit_date: NaiveDate,
    pub status: VisitStatus,
    #[serde(default)]
    pub add_on_lines: Vec<VisitAddOnLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_headcount: Option<u32>,
    #[serde(default)]
    pub duration_minutes: Option<u32>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub mileage: Option<Decimal>,
    #[serde(default)]
    pub chemical_applications: Vec<VisitChemicalApplication>,
    #[serde(default)]
    pub photos: Vec<VisitProofPhoto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

pub(super) fn service_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn record_route_visit(
    ws: &BooksWorkspace,
    req: RecordRouteVisitRequest,
) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.record_visit")?;
    let visit_id = req.visit_id.trim();
    if visit_id.is_empty() {
        return Err(ErpError::Validation("Choose a visit.".into()));
    }
    if req.mileage.is_some_and(|m| m < Decimal::ZERO) {
        return Err(ErpError::Validation("Enter zero miles or more.".into()));
    }

    let routes = list_recurring_routes(ws)?;
    let route = routes
        .iter()
        .find(|r| r.route_id == req.route_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound("This route is no longer available. Choose another visit.".into())
        })?;

    let ccy = ws.currency();
    let mut norm_addons = Vec::with_capacity(req.add_on_lines.len());
    for a in req.add_on_lines {
        let desc = a.description.trim();
        if desc.is_empty() {
            return Err(ErpError::Validation("Describe the extra work.".into()));
        }
        if a.quantity <= Decimal::ZERO || a.unit_price < Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter a positive quantity and a price of zero or more.".into(),
            ));
        }
        norm_addons.push(VisitAddOnLine {
            description: desc.to_string(),
            quantity: a.quantity,
            unit_price: round_ccy(a.unit_price, ccy),
            taxable: a.taxable,
        });
    }

    let mut norm_chems = Vec::with_capacity(req.chemical_applications.len());
    for mut ch in req.chemical_applications {
        ch.product_name = ch.product_name.trim().to_string();
        if ch.product_name.is_empty() {
            return Err(ErpError::Validation("Enter the product applied.".into()));
        }
        if ch.total_applied_amount < Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter zero or more for the amount applied.".into(),
            ));
        }
        ch.unit = ch.unit.trim().to_string();
        ch.notes = ch.notes.trim().to_string();
        norm_chems.push(ch);
    }

    let (visits, versions) = visit_snapshot(ws)?;
    let crew = req
        .crew_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let note = req
        .notes
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let previous = visits.iter().find(|v| v.visit_id == visit_id);
    if let Some(entry) = &req.field_entry_id {
        let Some(mut visit) = previous.cloned() else {
            return Err(ErpError::NotFound(
                "This visit is no longer on the schedule.".into(),
            ));
        };
        if entry.trim().is_empty()
            || visit.visit_date != req.visit_date
            || visit.route_id != route.route_id
        {
            return Err(ErpError::Validation(
                "The booking changed. Open the visit again before adding crew details.".into(),
            ));
        }
        let history = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_route_visit".into()),
            aggregate_id: Some(visit_id.into()),
            event_type: Some("books.route_visit_details".into()),
            ..Default::default()
        })?;
        if history
            .iter()
            .any(|e| e.correlation_id.as_ref() == Some(entry))
        {
            return Ok(visit);
        }
        if visit.status != req.status || visit.status == VisitStatus::Cancelled {
            return Err(ErpError::Validation(
                "The visit status changed. Open it again before saving crew details.".into(),
            ));
        }
        if !norm_addons.is_empty() && visit.return_visit().is_some() {
            return Err(ErpError::Validation("Keep this return free. Book new work separately.".into()));
        }
        if !norm_addons.is_empty() && let Some(line) = visit.sales_line() {
            return Err(ErpError::Validation(format!(
                "Record changes to the agreed price on order {}.", line.order_id
            )));
        }
        if !norm_addons.is_empty() && visit.billed_invoice_id.is_some() {
            return Err(ErpError::Validation(
                "This visit has been invoiced. Remove the new charges before saving your notes."
                    .into(),
            ));
        }
        if let Some(note) = note {
            visit.notes = Some(
                visit
                    .notes
                    .map_or_else(|| note.clone(), |prior| format!("{prior}\n{note}")),
            );
        }
        if let Some(minutes) = req.duration_minutes {
            visit.duration_minutes = minutes;
        }
        if let Some(miles) = req.mileage {
            visit.mileage = miles.round_dp(2);
        }
        if let Some(count) = req.crew_headcount {
            visit.crew_headcount = count.max(1);
        }
        if crew.is_some() {
            visit.crew_id = crew;
        }
        visit.add_on_lines.extend(norm_addons);
        visit.chemical_applications.extend(norm_chems);
        visit.photos.extend(req.photos);
        let event = EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            visit_id,
            "books.route_visit_details",
            serde_json::to_value(&visit)?,
        )
        .with_correlation(entry);
        ws.store()
            .append_expected("books_route_visit", visit_id, versions[visit_id], &[event])?;
        return Ok(visit);
    }

    if matches!(req.status, VisitStatus::Scheduled | VisitStatus::Cancelled) {
        return Err(ErpError::Validation("Schedule the visit from Jobs.".into()));
    }
    let visit = RouteVisit {
        appointment: None,
        visit_id: visit_id.to_string(),
        route_id: route.route_id.clone(),
        customer_id: route.customer_id.clone(),
        property_id: route.property_id.clone(),
        visit_date: req.visit_date,
        service_location: Some(service_location(
            ws,
            &route.customer_id,
            &route.property_id,
        )?),
        status: req.status,
        add_on_lines: norm_addons,
        crew_id: crew.or_else(|| route.assigned_crew_id.clone()),
        crew_headcount: req.crew_headcount.unwrap_or(1).max(1),
        duration_minutes: req.duration_minutes.unwrap_or(0),
        mileage: req.mileage.unwrap_or_default().round_dp(2),
        chemical_applications: norm_chems,
        photos: req.photos,
        notes: note,
        billed_invoice_id: None,
        billed_invoice_date: None,
        batch_id: None,
    };

    if let Some(prev) = previous {
        if prev.route_id == visit.route_id
            && prev.visit_date == visit.visit_date
            && prev.status == visit.status
            && prev.appointment.is_none()
            && prev.add_on_lines == visit.add_on_lines
            && prev.duration_minutes == visit.duration_minutes
            && prev.mileage == visit.mileage
            && prev.notes == visit.notes
            && prev.crew_id == visit.crew_id
        {
            return Ok(prev.clone());
        }
        return Err(ErpError::Validation(
            "That visit already exists. Open it to add crew details.".into(),
        ));
    }

    if visit.status == VisitStatus::Completed {
        jobs::check_completion_date(visit.visit_date)?;
    }
    let name = service_key(&route.name);
    if visit.status == VisitStatus::Completed
        && visits.iter().any(|v| {
            v.customer_id == visit.customer_id
                && v.property_id == visit.property_id
                && v.visit_date == visit.visit_date
                && matches!(v.status, VisitStatus::Scheduled | VisitStatus::Completed)
                && (v.route_id == visit.route_id
                    || v.appointment
                        .as_ref()
                        .map(|a| &a.name)
                        .or_else(|| {
                            routes
                                .iter()
                                .find(|r| r.route_id == v.route_id)
                                .map(|r| &r.name)
                        })
                        .is_some_and(|other| service_key(other) == name))
        })
    {
        return Err(ErpError::Validation(format!(
            "{} already has a visit on {}. Choose it in Field visits to add notes, or book a separate time in Jobs.",
            route.name, visit.visit_date
        )));
    }
    let event = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        visit_id,
        "books.route_visit_recorded",
        serde_json::to_value(&visit)?,
    )
    .with_occurred_at(date_to_utc(req.visit_date));
    if visit.status == VisitStatus::Completed {
        // Two disconnected devices can submit the same unscheduled stop with different IDs.
        let stop = serde_json::to_string(&(
            ws.company(),
            &visit.customer_id,
            &visit.property_id,
            visit.visit_date,
            name,
        ))?;
        let claim = EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_field_stop",
            &stop,
            "books.field_stop_logged",
            serde_json::json!({ "visit_id": visit_id }),
        );
        ws.store().append_expected_all(
            &[
                ("books_route_visit", visit_id, 0),
                ("books_field_stop", &stop, 0),
            ],
            &[event, claim],
        )?;
    } else {
        ws.store()
            .append_expected("books_route_visit", visit_id, 0, &[event])?;
    }
    Ok(visit)
}

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitAgreement {
    pub id: String,
    pub cadence: RouteCadence,
    pub position: u8,
    pub count: u8,
    pub original_date: NaiveDate,
    pub changes: Vec<AgreementChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgreementChange {
    pub action: AgreementAction,
    pub reason: String,
    pub by: String,
    pub at: chrono::DateTime<chrono::Utc>,
    pub crew_id: Option<String>,
    pub start_time: Option<NaiveTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgreementAction {
    Assign,
    Skip,
    Restore,
}

#[derive(Debug, Deserialize)]
pub struct ReviseVisits {
    pub agreement_id: String,
    pub visits: Vec<SelectedVisit>,
    pub action: AgreementAction,
    pub crew_id: Option<String>,
    pub start_time: Option<NaiveTime>,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Deserialize)]
pub struct SelectedVisit {
    pub visit_id: String,
    pub revision: u64,
}

pub fn revise_visits(ws: &BooksWorkspace, req: ReviseVisits) -> ErpResult<Vec<RouteVisit>> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "revise recurring visits")?;
    let reason = req.reason.trim();
    if reason.is_empty() || reason.chars().count() > 300 {
        return Err(ErpError::Validation(
            "Give a reason in 300 characters or fewer.".into(),
        ));
    }
    let crew = clean(req.crew_id);
    if req.action == AgreementAction::Assign && crew.is_none() && req.start_time.is_none() {
        return Err(ErpError::Validation(
            "Enter a new crew or start time.".into(),
        ));
    }
    let ids: BTreeSet<_> = req.visits.iter().map(|v| v.visit_id.as_str()).collect();
    if ids.is_empty() || ids.len() != req.visits.len() || ids.len() > 52 {
        return Err(ErpError::Validation(
            "Choose each visit once, from one agreement.".into(),
        ));
    }
    let (visits, versions) = visit_snapshot(ws)?;
    let (selected, mut others): (Vec<_>, Vec<_>) = visits
        .into_iter()
        .partition(|visit| ids.contains(visit.visit_id.as_str()));
    if selected.len() != ids.len()
        || req
            .visits
            .iter()
            .any(|v| versions.get(&v.visit_id) != Some(&v.revision))
    {
        return Err(ErpError::Validation(
            "The schedule changed. Refresh and choose the visits again.".into(),
        ));
    }
    let now = chrono::Utc::now();
    let mut updates = Vec::new();
    let mut events = Vec::new();
    for mut visit in selected {
        let appointment = visit
            .appointment
            .as_mut()
            .filter(|a| a.sales_line.is_none())
            .ok_or_else(|| ErpError::Validation("Choose visits on this agreement.".into()))?;
        let agreement = appointment
            .agreement
            .as_mut()
            .filter(|a| a.id == req.agreement_id)
            .ok_or_else(|| ErpError::Validation("Choose visits on this agreement.".into()))?;
        let restoring = req.action == AgreementAction::Restore;
        let eligible = if restoring {
            visit.status == VisitStatus::Skipped
                && agreement
                    .changes
                    .last()
                    .is_some_and(|c| c.action == AgreementAction::Skip)
        } else {
            visit.status == VisitStatus::Scheduled
        };
        if !eligible
            || visit.billed_invoice_id.is_some()
            || visit.duration_minutes != 0
            || !visit.photos.is_empty()
            || !visit.add_on_lines.is_empty()
            || !visit.chemical_applications.is_empty()
            || !visit.mileage.is_zero()
        {
            return Err(ErpError::Validation(format!(
                "Check job {}. Only unworked visits can be changed.",
                visit.visit_id
            )));
        }
        match req.action {
            AgreementAction::Skip => visit.status = VisitStatus::Skipped,
            AgreementAction::Restore => visit.status = VisitStatus::Scheduled,
            AgreementAction::Assign => {
                if let Some(value) = &crew {
                    visit.crew_id = Some(value.clone());
                }
                if let Some(time) = req.start_time {
                    appointment.start_time = Some(time);
                }
            }
        }
        agreement.changes.push(AgreementChange {
            action: req.action,
            by: actor.display_name.clone(),
            at: now,
            reason: reason.to_owned(),
            crew_id: visit.crew_id.clone(),
            start_time: appointment.start_time,
        });
        if visit.status == VisitStatus::Scheduled {
            check_slot(&others, &visit)?;
            others.push(visit.clone());
        }
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_route_visit",
            &visit.visit_id,
            "books.route_visit_details",
            serde_json::to_value(&visit)?,
        ));
        updates.push(visit);
    }
    let expected: Vec<_> = req
        .visits
        .iter()
        .map(|v| ("books_route_visit", v.visit_id.as_str(), v.revision))
        .collect();
    ws.store().append_expected_all(&expected, &events)?;
    Ok(updates)
}

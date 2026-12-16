use super::*;
use bomcad_issues::ReturnAction;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnVisit {
    pub original: String,
    pub ticket_key: String,
}

impl RouteVisit {
    pub fn return_visit(&self) -> Option<&ReturnVisit> {
        self.appointment.as_ref()?.return_visit.as_ref()
    }

    pub(super) fn unworked(&self) -> bool {
        self.billed_invoice_id.is_none()
            && self.duration_minutes == 0
            && self.photos.is_empty()
            && self.add_on_lines.is_empty()
            && self.chemical_applications.is_empty()
            && self.mileage.is_zero()
    }

    pub(super) fn check_return_date(&self, previous: &[RouteVisit]) -> ErpResult<()> {
        let Some(callback) = self.return_visit() else {
            return Ok(());
        };
        let start = |v: &RouteVisit| v.appointment.as_ref().and_then(|a| a.start_time);
        let fits = previous.iter().any(|v| {
            v.visit_id == callback.original
                && v.status == VisitStatus::Completed
                && (v.visit_date < self.visit_date
                    || v.visit_date == self.visit_date
                        && !start(self)
                            .zip(start(v))
                            .is_some_and(|(new, old)| new <= old))
        });
        if !fits {
            return Err(ErpError::Validation(
                "Schedule the return after the original visit.".into(),
            ));
        }
        Ok(())
    }
}

pub(super) fn return_route(
    ws: &BooksWorkspace,
    original: &RouteVisit,
) -> ErpResult<RecurringRoute> {
    let mut route = list_recurring_routes(ws)?
        .into_iter()
        .find(|r| r.route_id == original.route_id)
        .ok_or_else(|| ErpError::Validation("Open the original job to check its site.".into()))?;
    route.customer_id.clone_from(&original.customer_id);
    route.property_id.clone_from(&original.property_id);
    route.assigned_crew_id = None;
    route.name = format!(
        "Return visit · {}",
        original
            .appointment
            .as_ref()
            .map_or(&route.name, |a| &a.name)
    );
    route.line_items = vec![RouteLineItem {
        description: route.name.clone(),
        quantity: Decimal::ONE,
        unit_price: Decimal::ZERO,
        taxable: false,
        revenue_account: None,
    }];
    Ok(route)
}

#[derive(Debug, Deserialize)]
pub struct CancelReturn {
    pub visit: SelectedVisit,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

pub fn cancel_return(ws: &BooksWorkspace, req: CancelReturn) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "cancel return")?;
    let (mut selected, _) = selected_visits(ws, std::slice::from_ref(&req.visit))?;
    let mut visit = selected.remove(0);
    let callback = visit
        .return_visit()
        .filter(|_| visit.status == VisitStatus::Scheduled && visit.unworked())
        .ok_or_else(|| {
            ErpError::Validation("Choose a scheduled return before the crew starts work.".into())
        })?;
    let event = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        &visit.visit_id,
        "books.route_visit_cancelled",
        serde_json::json!({"ticket_key":callback.ticket_key}),
    );
    ws.tenant_db()
        .ok_or_else(|| ErpError::Validation("Open the company that owns this return.".into()))?
        .with_writer_tx(|tx| {
            IssueEngine::record_return(
                tx,
                &actor,
                ws.company(),
                &callback.ticket_key,
                &callback.original,
                &visit.visit_id,
                ReturnAction::Cancel(req.reason),
            )?;
            TenantDb::append_expected_in_tx(
                tx,
                &[("books_route_visit", &visit.visit_id, req.visit.revision)],
                &[event],
            )?;
            Ok(())
        })?;
    visit.status = VisitStatus::Cancelled;
    Ok(visit)
}

//! Commercial terms that a decision covers and the history of edits to those terms.
use crate::{
    MasterError, MasterResult, MasterStore, SalesOrderLineRecord, SalesOrderNoteRecord,
    SalesOrderRecord, SalesOrderStatus,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, ProposalRecord};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::BTreeMap;

impl SalesOrderLineRecord {
    pub fn service_visit(&self) -> Option<&str> {
        self.configuration_json
            .as_ref()?
            .get("service_visit_id")?
            .as_str()
    }
}

impl SalesOrderRecord {
    pub fn is_pickup_hold(&self) -> bool {
        self.lines.iter().any(|line| {
            line.configuration_json.as_ref().and_then(|v| v.get("pickup_hold")).is_some()
        })
    }

    pub fn check_line_change(&self, line_no: u32) -> ErpResult<()> {
        if self.is_pickup_hold() {
            return Err(ErpError::Validation(
                "Release this hold before changing the item, quantity, location or price.".into(),
            ));
        }
        if let Some(id) = self
            .lines
            .iter()
            .find(|l| l.line_no == line_no)
            .and_then(|l| l.service_visit())
        {
            return Err(ErpError::Validation(format!(
                "Line {line_no} is booked on job {id}. Keep the agreed service and rate. Put additional work on a separate line."
            )));
        }
        Ok(())
    }

    fn check_appointments(&self, updated: &Self) -> ErpResult<()> {
        for line in self.lines.iter().filter(|l| l.service_visit().is_some()) {
            let Some(next) = updated.lines.iter().find(|l| l.line_no == line.line_no) else {
                self.check_line_change(line.line_no)?;
                continue;
            };
            if self.price_terms(line) != updated.price_terms(next)
                || line.description != next.description
                || line.configuration_json != next.configuration_json
            {
                self.check_line_change(line.line_no)?;
            }
        }
        for line in updated.lines.iter().filter(|l| l.service_visit().is_some()) {
            if !self
                .lines
                .iter()
                .any(|l| l.line_no == line.line_no && l.service_visit() == line.service_visit())
            {
                return Err(ErpError::Validation(
                    "Book the service from the saved order.".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn pending_prices(
        db: &TenantDb,
        company: &CompanyCode,
    ) -> ErpResult<BTreeMap<String, Value>> {
        let mut requests = BTreeMap::new();
        for row in db.query_proposals(company, None)? {
            if row.kind != "pricing_approval"
                || matches!(row.status.as_str(), "executed" | "rejected")
            {
                continue;
            }
            let request: ProposalRecord = serde_json::from_str(&row.payload_json)?;
            if request.company == *company && request.payload.get("terms").is_some() {
                requests.insert(request.id, request.payload);
            }
        }
        Ok(requests)
    }

    pub fn awaiting_price(&self, id: &str, payload: &Value) -> bool {
        payload["sales_order_id"] == self.id
            && self.has_current_price(&payload["terms"])
            && self.notes.iter().any(|note| {
                note.proposal_id.as_deref() == Some(id)
                    && payload["note_id"] == note.id
                    && !note.resolved
            })
    }

    pub fn price_terms(&self, line: &SalesOrderLineRecord) -> Value {
        json!({
            "customer": self.customer_id,
            "plant": self.plant_id,
            "currency": self.currency,
            "line": line.line_no,
            "item": line.item_id,
            "quantity": line.qty_ordered.normalize().to_string(),
            "unit": line.unit,
            "price": line.unit_price.normalize().to_string(),
            "revision": line.configuration_json.as_ref().and_then(|v| v.get("price_revision")),
        })
    }

    pub fn has_current_price(&self, terms: &Value) -> bool {
        matches!(
            self.status,
            SalesOrderStatus::Draft
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
                | SalesOrderStatus::PartiallyShipped
        ) && self.lines.iter().any(|line| {
            terms["line"] == line.line_no
                && line.qty_ordered > line.qty_shipped
                && self.price_terms(line) == *terms
        })
    }
}

pub(crate) fn prepare_edit(
    db: &TenantDb,
    actor: &Actor,
    id: &str,
    payload: Value,
) -> MasterResult<Value> {
    let mut edited: SalesOrderRecord = serde_json::from_value(payload)
        .map_err(|e| MasterError::Validation(format!("Check the sales order: {e}")))?;
    let existing = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, id))?
        .ok_or_else(|| MasterError::NotFound(format!("Order {id} not found")))?;
    let original = existing.data;
    super::governance::authorize_any_for_company(
        actor,
        &existing.company,
        super::permissions_for_master_kind(
            super::EntityKind::SalesOrder,
            super::MasterWriteAction::Update,
        ),
    )?;
    if edited.is_pickup_hold() != original.is_pickup_hold() {
        return Err(MasterError::Validation(
            "Use the counter to hold an item or release it.".into(),
        ));
    }
    if original.is_pickup_hold()
        && (edited.lines != original.lines
            || edited.customer_id != original.customer_id
            || edited.plant_id != original.plant_id
            || edited.status != original.status
            || edited.payment_terms_days != original.payment_terms_days
            || edited.order_date != original.order_date
            || edited.requested_date != original.requested_date
            || edited.currency != original.currency
            || edited.partners != original.partners)
    {
        return Err(MasterError::Validation(
            "Release this hold at the counter before changing its terms.".into(),
        ));
    }
    original.check_appointments(&edited)?;
    edited.notes = original.notes.clone();
    let mut changes = Vec::new();
    for line in &mut edited.lines {
        let before = original.lines.iter().find(|l| l.line_no == line.line_no);
        let revised = before.is_none_or(|l| {
            l.item_id != line.item_id
                || l.unit_price != line.unit_price
                || l.unit != line.unit
                || l.qty_ordered != line.qty_ordered
        }) || original.customer_id != edited.customer_id
            || original.plant_id != edited.plant_id
            || original.currency != edited.currency;
        let revision = if revised {
            Some(json!(existing.version + 1))
        } else {
            before.and_then(|l| {
                l.configuration_json
                    .as_ref()?
                    .get("price_revision")
                    .cloned()
            })
        };
        if let Some(rev) = revision {
            let fields = line
                .configuration_json
                .get_or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| MasterError::Validation("Check the item configuration.".into()))?;
            fields.insert("price_revision".into(), rev);
        } else if let Some(fields) = line
            .configuration_json
            .as_mut()
            .and_then(Value::as_object_mut)
        {
            fields.remove("price_revision");
        }
        if let Some(old) = before.filter(|_| revised) {
            changes.push(format!(
                "Line {} · {} × {} {} at {} {} → {} × {} {} at {} {}",
                old.line_no,
                old.item_id.as_str(),
                old.qty_ordered.normalize(),
                old.unit,
                old.unit_price,
                original.currency.as_str(),
                line.item_id.as_str(),
                line.qty_ordered.normalize(),
                line.unit,
                line.unit_price,
                edited.currency.as_str()
            ));
        }
    }
    if edited
        .notes
        .iter()
        .any(|n| !n.resolved && n.proposal_id.is_some())
    {
        let pending = SalesOrderRecord::pending_prices(db, &existing.company)?;
        let mut superseded = Vec::new();
        for (index, note) in edited.notes.iter().enumerate() {
            if !note.resolved
                && let Some(id) = &note.proposal_id
                && let Some(request) = pending.get(id)
                && !edited.awaiting_price(id, request)
            {
                superseded.push(index);
            }
        }
        for index in superseded {
            let note = &mut edited.notes[index];
            note.resolved = true;
            note.status = "resolved".into();
            note.workaround_summary = Some("Closed when the order terms changed.".into());
        }
    }
    if !changes.is_empty() {
        edited.notes.push(SalesOrderNoteRecord {
            id: format!("PRICE-{}-{}", id, existing.version + 1),
            created_at: Utc::now().to_rfc3339(),
            author: actor.display_name.clone(),
            department: Some("Sales".into()),
            kind: "note".into(),
            body: changes.join("\n"),
            resolved: true,
            status: "resolved".into(),
            assignee: None,
            priority: None,
            linked_blocker_code: None,
            workaround_summary: None,
            proposal_id: None,
        });
    }
    Ok(serde_json::to_value(edited).map_err(ErpError::from)?)
}

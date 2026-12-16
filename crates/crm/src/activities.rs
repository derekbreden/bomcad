use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
};
use bomcad_master::{CustomerRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::accounts::{hydrate_owner_json, load_customer_owner_state};
use crate::shared::{
    CRM_WRITER_ID, CrmContext, MemberInfo, build_mailto_href, build_tel_href, customer_best_email,
    customer_best_phone, de_double_option_string, ensure_scope, find_active_member,
    load_customer_for_company, load_customers_map, parse_datetime_utc, parse_naive_date,
    resolve_company, resolve_member_display, today_utc, trim_opt,
};

pub const AGG_ACTIVITY: &str = "crm_activity";
pub const EV_ACT_LOGGED: &str = "crm.activity_logged";
pub const EV_ACT_UPDATED: &str = "crm.activity_updated";

fn parse_activity_kind(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "call" => Ok("call"),
        "email" => Ok("email"),
        "meeting" => Ok("meeting"),
        "note" => Ok("note"),
        "estimate_request" => Ok("estimate_request"),
        other => Err(ErpError::Validation(format!(
            "unsupported activity kind '{other}': choose call, email, meeting, note, or estimate_request"
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActivityLoggedPayload {
    id: String,
    customer_id: String,
    kind: String,
    subject: String,
    #[serde(default)]
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_phone: Option<String>,
    occurred_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_due_date: Option<NaiveDate>,
    #[serde(default)]
    follow_up_completed: bool,
    owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opportunity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActivityUpdatedPayload {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default)]
    outcome_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    #[serde(default)]
    follow_up_due_date_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_due_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_completed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ActivityState {
    id: String,
    company: CompanyCode,
    customer_id: String,
    kind: String,
    subject: String,
    summary: String,
    outcome: Option<String>,
    contact_name: Option<String>,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    occurred_at: DateTime<Utc>,
    follow_up_due_date: Option<NaiveDate>,
    follow_up_completed: bool,
    follow_up_completed_at: Option<DateTime<Utc>>,
    owner_user_id: String,
    owner_display_name: Option<String>,
    opportunity_id: Option<String>,
    sales_order_id: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateActivityRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub kind: String,
    pub subject: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub contact_name: Option<String>,
    #[serde(default)]
    pub contact_email: Option<String>,
    #[serde(default)]
    pub contact_phone: Option<String>,
    #[serde(default)]
    pub occurred_at: Option<String>,
    #[serde(default)]
    pub follow_up_due_date: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub opportunity_id: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateActivityRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub outcome: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub follow_up_due_date: Option<Option<String>>,
    #[serde(default)]
    pub follow_up_completed: Option<bool>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListFollowUpsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub include_completed: bool,
    #[serde(default)]
    pub overdue_only: bool,
}

impl CrmEngine {
    pub fn list_customer_activities(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        company_opt: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company_opt)?;
        ensure_scope(ctx.actor, &company, None, "read_activities")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let today = today_utc();

        let mut list: Vec<ActivityState> = load_company_activities(db, &company)?
            .into_values()
            .filter(|a| a.customer_id == cust.id.as_str())
            .collect();
        list.sort_by(|a, b| b.occurred_at.cmp(&a.occurred_at).then(b.id.cmp(&a.id)));

        let open_follow_up_count = list
            .iter()
            .filter(|a| is_follow_up(a) && !a.follow_up_completed)
            .count();
        let activities: Vec<Value> = list
            .iter()
            .map(|a| hydrate_activity(a, Some(&cust), ctx.members, today))
            .collect();

        let cust_email = customer_best_email(&cust);
        let cust_phone = customer_best_phone(&cust);
        let owner = load_customer_owner_state(db, &company, cust.id.as_str())?;
        let owner_json = owner.map(|o| hydrate_owner_json(&company, &cust, &o, ctx.members));

        Ok(json!({
            "company": company.as_str(),
            "customer_id": cust.id.as_str(),
            "customer_name": cust.name,
            "customer_email": cust_email,
            "customer_phone": cust_phone,
            "mailto_href": build_mailto_href(cust_email.as_deref()),
            "tel_href": build_tel_href(cust_phone.as_deref()),
            "account_owner": owner_json,
            "open_follow_up_count": open_follow_up_count,
            "total": activities.len(),
            "activities": activities,
        }))
    }

    pub fn create_customer_activity(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        req: CreateActivityRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "create_activity")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let kind = parse_activity_kind(&req.kind)?;
        let subject = req.subject.trim().to_string();
        if subject.is_empty() {
            return Err(ErpError::Validation("activity subject cannot be empty".into()));
        }

        let now = Utc::now();
        let occurred_at = match trim_opt(req.occurred_at.as_deref()) {
            Some(raw) => parse_datetime_utc(&raw, "occurred_at")?,
            None => now,
        };
        let follow_up_due_date = trim_opt(req.follow_up_due_date.as_deref())
            .as_deref()
            .map(|r| parse_naive_date(r, "follow_up_due_date"))
            .transpose()?;

        let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
            Some(raw) => {
                let m = find_active_member(ctx.members, &raw)?;
                (m.user_id.clone(), Some(m.display_name.clone()))
            }
            None => (ctx.actor.id.clone(), Some(ctx.actor.display_name.clone())),
        };

        let seq = db.next_sequence(&format!("ACT-{}", company.as_str()))?;
        let id = format!("ACT-{seq:05}");

        let payload = ActivityLoggedPayload {
            id: id.clone(),
            customer_id: cust.id.as_str().to_string(),
            kind: kind.to_string(),
            subject,
            summary: req.summary.trim().to_string(),
            outcome: trim_opt(req.outcome.as_deref()),
            contact_name: trim_opt(req.contact_name.as_deref()),
            contact_email: trim_opt(req.contact_email.as_deref()),
            contact_phone: trim_opt(req.contact_phone.as_deref()),
            occurred_at,
            follow_up_due_date,
            follow_up_completed: false,
            owner_user_id,
            owner_display_name,
            opportunity_id: trim_opt(req.opportunity_id.as_deref()),
            sales_order_id: trim_opt(req.sales_order_id.as_deref()),
            created_by: ctx.actor.id.clone(),
            created_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_ACTIVITY,
            &id,
            EV_ACT_LOGGED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let saved = load_single_activity(db, ctx.actor, Some(company.as_str()), &id)?;
        Ok(hydrate_activity(&saved, Some(&cust), ctx.members, today_utc()))
    }

    pub fn update_activity(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        req: UpdateActivityRequest,
    ) -> ErpResult<Value> {
        let existing = load_single_activity(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_scope(ctx.actor, &company, None, "update_activity")?;

        let subject = match req.subject {
            Some(s) => {
                let trimmed = s.trim().to_string();
                if trimmed.is_empty() {
                    return Err(ErpError::Validation("activity subject cannot be empty".into()));
                }
                Some(trimmed)
            }
            None => None,
        };
        let summary = req.summary.map(|s| s.trim().to_string());
        let (outcome_changed, outcome) = match req.outcome {
            None => (false, None),
            Some(inner) => (true, trim_opt(inner.as_deref())),
        };
        let (follow_up_due_date_changed, follow_up_due_date) = match req.follow_up_due_date {
            None => (false, None),
            Some(None) => (true, None),
            Some(Some(raw)) if raw.trim().is_empty() => (true, None),
            Some(Some(raw)) => (true, Some(parse_naive_date(&raw, "follow_up_due_date")?)),
        };

        let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
            Some(raw) => {
                let m = find_active_member(ctx.members, &raw)?;
                (Some(m.user_id.clone()), Some(m.display_name.clone()))
            }
            None => (None, None),
        };

        let payload = ActivityUpdatedPayload {
            id: existing.id.clone(),
            subject,
            summary,
            outcome_changed,
            outcome,
            follow_up_due_date_changed,
            follow_up_due_date,
            follow_up_completed: req.follow_up_completed,
            owner_user_id,
            owner_display_name,
            updated_by: ctx.actor.id.clone(),
            updated_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_ACTIVITY,
            &existing.id,
            EV_ACT_UPDATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_activity(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        let cust = db
            .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, &updated.customer_id))
            .ok()
            .flatten()
            .map(|s| s.data);
        Ok(hydrate_activity(
            &updated,
            cust.as_ref(),
            ctx.members,
            today_utc(),
        ))
    }

    pub fn list_follow_ups(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        query: &ListFollowUpsQuery,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, query.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "read_follow_ups")?;

        let owner_filter = trim_opt(query.owner_user_id.as_deref());
        let customer_filter = trim_opt(query.customer_id.as_deref());
        let today = today_utc();
        let customers = load_customers_map(db, &company)?;

        let mut items: Vec<ActivityState> = load_company_activities(db, &company)?
            .into_values()
            .filter(is_follow_up)
            .filter(|a| query.include_completed || !a.follow_up_completed)
            .filter(|a| owner_filter.as_deref().is_none_or(|uid| a.owner_user_id == uid))
            .filter(|a| customer_filter.as_deref().is_none_or(|cid| a.customer_id == cid))
            .filter(|a| {
                !query.overdue_only
                    || a.follow_up_due_date
                        .is_some_and(|d| !a.follow_up_completed && d < today)
            })
            .collect();

        items.sort_by(|a, b| {
            a.follow_up_due_date.is_none()
                .cmp(&b.follow_up_due_date.is_none())
                .then(a.follow_up_due_date.cmp(&b.follow_up_due_date))
                .then(a.created_at.cmp(&b.created_at))
        });

        let overdue_count = items
            .iter()
            .filter(|a| {
                a.follow_up_due_date
                    .is_some_and(|d| !a.follow_up_completed && d < today)
            })
            .count();

        let follow_ups: Vec<Value> = items
            .iter()
            .map(|a| hydrate_activity(a, customers.get(&a.customer_id), ctx.members, today))
            .collect();

        Ok(json!({
            "company": company.as_str(),
            "total": follow_ups.len(),
            "overdue_count": overdue_count,
            "follow_ups": follow_ups,
        }))
    }
}

fn is_follow_up(activity: &ActivityState) -> bool {
    activity.follow_up_due_date.is_some() || activity.kind == "estimate_request"
}

fn replay_activities(events: Vec<EventEnvelope>) -> BTreeMap<String, ActivityState> {
    let mut map = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_ACT_LOGGED => {
                if let Ok(p) = serde_json::from_value::<ActivityLoggedPayload>(ev.payload) {
                    map.insert(
                        p.id.clone(),
                        ActivityState {
                            id: p.id,
                            company: ev.company,
                            customer_id: p.customer_id,
                            kind: p.kind,
                            subject: p.subject,
                            summary: p.summary,
                            outcome: p.outcome,
                            contact_name: p.contact_name,
                            contact_email: p.contact_email,
                            contact_phone: p.contact_phone,
                            occurred_at: p.occurred_at,
                            follow_up_due_date: p.follow_up_due_date,
                            follow_up_completed: p.follow_up_completed,
                            follow_up_completed_at: None,
                            owner_user_id: p.owner_user_id,
                            owner_display_name: p.owner_display_name,
                            opportunity_id: p.opportunity_id,
                            sales_order_id: p.sales_order_id,
                            created_by: p.created_by,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                        },
                    );
                }
            }
            EV_ACT_UPDATED => {
                if let Ok(p) = serde_json::from_value::<ActivityUpdatedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    if let Some(s) = p.subject {
                        st.subject = s;
                    }
                    if let Some(s) = p.summary {
                        st.summary = s;
                    }
                    if p.outcome_changed {
                        st.outcome = p.outcome;
                    }
                    if p.follow_up_due_date_changed {
                        st.follow_up_due_date = p.follow_up_due_date;
                    }
                    if let Some(done) = p.follow_up_completed {
                        st.follow_up_completed = done;
                        st.follow_up_completed_at = done.then_some(p.updated_at);
                    }
                    if let Some(uid) = p.owner_user_id {
                        st.owner_user_id = uid;
                        st.owner_display_name = p.owner_display_name;
                    }
                    st.updated_at = p.updated_at;
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_activities(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, ActivityState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_ACTIVITY.to_string()),
        ..Default::default()
    })?;
    Ok(replay_activities(events))
}

fn load_single_activity(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<ActivityState> {
    let trimmed = id.trim();
    let preferred = resolve_company(db, actor, requested_company)?;
    let evs = db.query(&EventFilter {
        company: Some(preferred),
        aggregate_type: Some(AGG_ACTIVITY.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    if let Some(act) = replay_activities(evs).remove(trimmed) {
        ensure_scope(actor, &act.company, None, "read_activity")?;
        return Ok(act);
    }
    if requested_company.is_none() {
        let all = db.query(&EventFilter {
            aggregate_type: Some(AGG_ACTIVITY.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })?;
        if let Some(act) = replay_activities(all).remove(trimmed) {
            ensure_scope(actor, &act.company, None, "read_activity")?;
            return Ok(act);
        }
    }
    Err(ErpError::NotFound(format!(
        "activity '{trimmed}' was not found"
    )))
}

fn hydrate_activity(
    act: &ActivityState,
    customer: Option<&CustomerRecord>,
    members: &[MemberInfo],
    today: NaiveDate,
) -> Value {
    let (owner_name, owner_email) =
        resolve_member_display(members, &act.owner_user_id, act.owner_display_name.as_deref());
    let eff_email = act
        .contact_email
        .clone()
        .or_else(|| customer.and_then(customer_best_email));
    let eff_phone = act
        .contact_phone
        .clone()
        .or_else(|| customer.and_then(customer_best_phone));
    let is_overdue = act
        .follow_up_due_date
        .is_some_and(|due| !act.follow_up_completed && due < today);

    json!({
        "id": act.id,
        "company": act.company.as_str(),
        "customer_id": act.customer_id,
        "customer_name": customer.map(|c| c.name.clone()).unwrap_or_else(|| act.customer_id.clone()),
        "kind": act.kind,
        "subject": act.subject,
        "summary": act.summary,
        "outcome": act.outcome,
        "contact_name": act.contact_name,
        "contact_email": eff_email,
        "contact_phone": eff_phone,
        "mailto_href": build_mailto_href(eff_email.as_deref()),
        "tel_href": build_tel_href(eff_phone.as_deref()),
        "occurred_at": act.occurred_at,
        "follow_up_due_date": act.follow_up_due_date,
        "follow_up_completed": act.follow_up_completed,
        "follow_up_completed_at": act.follow_up_completed_at,
        "is_overdue": is_overdue,
        "owner_user_id": act.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email,
        "opportunity_id": act.opportunity_id,
        "sales_order_id": act.sales_order_id,
        "created_by": act.created_by,
        "created_at": act.created_at,
        "updated_at": act.updated_at,
    })
}

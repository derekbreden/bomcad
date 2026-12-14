use std::collections::BTreeMap;

use bomcad_books::{de_decimal_flex, de_opt_decimal_flex};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
};
use bomcad_master::CustomerRecord;
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, MemberInfo, de_double_option_string, ensure_scope,
    find_active_member, fmt_2dp, load_company_currency, load_customer_for_company,
    load_customers_map, parse_naive_date, resolve_company, resolve_member_display, round_2dp,
    today_utc, trim_opt,
};

pub const AGG_OPPORTUNITY: &str = "crm_opportunity";
pub const EV_OPP_CREATED: &str = "crm.opportunity_created";
pub const EV_OPP_UPDATED: &str = "crm.opportunity_updated";

pub const OPPORTUNITY_STAGES: &[&str] = &[
    "lead",
    "qualified",
    "proposal",
    "negotiation",
    "closed_won",
    "closed_lost",
];

fn parse_stage(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lead" => Ok("lead"),
        "qualified" => Ok("qualified"),
        "proposal" => Ok("proposal"),
        "negotiation" => Ok("negotiation"),
        "closed_won" => Ok("closed_won"),
        "closed_lost" => Ok("closed_lost"),
        other => Err(ErpError::Validation(format!(
            "unsupported opportunity stage '{other}'"
        ))),
    }
}

fn default_probability_for_stage(stage: &str) -> u8 {
    match stage {
        "lead" => 15,
        "qualified" => 35,
        "proposal" => 60,
        "negotiation" => 80,
        "closed_won" => 100,
        "closed_lost" => 0,
        _ => 15,
    }
}

fn is_closed_stage(stage: &str) -> bool {
    matches!(stage, "closed_won" | "closed_lost")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpportunityCreatedPayload {
    id: String,
    title: String,
    customer_id: String,
    stage: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    currency: String,
    probability_pct: u8,
    expected_close_date: NaiveDate,
    owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loss_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpportunityUpdatedPayload {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probability_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_close_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default)]
    quote_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default)]
    sales_order_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    #[serde(default)]
    next_step_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_step: Option<String>,
    #[serde(default)]
    loss_reason_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loss_reason: Option<String>,
    #[serde(default)]
    notes_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct OpportunityState {
    id: String,
    company: CompanyCode,
    title: String,
    customer_id: String,
    stage: String,
    amount: Decimal,
    currency: String,
    probability_pct: u8,
    expected_close_date: NaiveDate,
    owner_user_id: String,
    owner_display_name: Option<String>,
    quote_id: Option<String>,
    sales_order_id: Option<String>,
    next_step: Option<String>,
    loss_reason: Option<String>,
    notes: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
}

impl OpportunityState {
    fn weighted_amount(&self) -> Decimal {
        round_2dp(self.amount * Decimal::from(self.probability_pct) / Decimal::from(100))
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListOpportunitiesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub include_closed: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateOpportunityRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub title: String,
    pub customer_id: String,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub probability_pct: Option<i32>,
    #[serde(default)]
    pub expected_close_date: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub quote_id: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub next_step: Option<String>,
    #[serde(default)]
    pub loss_reason: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateOpportunityRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub probability_pct: Option<i32>,
    #[serde(default)]
    pub expected_close_date: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub quote_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub sales_order_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub next_step: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub loss_reason: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub notes: Option<Option<String>>,
}

impl CrmEngine {
    pub fn list_opportunities(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        query: &ListOpportunitiesQuery,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, query.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "read_opportunities")?;

        let stage_filter = trim_opt(query.stage.as_deref())
            .as_deref()
            .map(parse_stage)
            .transpose()?;
        let owner_filter = trim_opt(query.owner_user_id.as_deref());
        let customer_filter = trim_opt(query.customer_id.as_deref());
        let include_closed = query.include_closed.unwrap_or(true);

        let customers = load_customers_map(db, &company)?;
        let mut opps: Vec<OpportunityState> = load_company_opportunities(db, &company)?
            .into_values()
            .filter(|o| stage_filter.is_none_or(|s| o.stage == s))
            .filter(|o| owner_filter.as_deref().is_none_or(|uid| o.owner_user_id == uid))
            .filter(|o| customer_filter.as_deref().is_none_or(|cid| o.customer_id == cid))
            .filter(|o| include_closed || stage_filter.is_some() || !is_closed_stage(&o.stage))
            .collect();
        opps.sort_by(|a, b| {
            a.expected_close_date
                .cmp(&b.expected_close_date)
                .then(b.updated_at.cmp(&a.updated_at))
        });

        let total_unweighted: Decimal = opps.iter().map(|o| o.amount).sum();
        let total_weighted: Decimal = opps.iter().map(OpportunityState::weighted_amount).sum();
        let rows: Vec<Value> = opps
            .iter()
            .map(|o| hydrate_opportunity(o, &customers, ctx.members))
            .collect();

        Ok(json!({
            "company": company.as_str(),
            "total": rows.len(),
            "total_unweighted": fmt_2dp(total_unweighted),
            "total_weighted": fmt_2dp(total_weighted),
            "opportunities": rows,
        }))
    }

    pub fn get_opportunity(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let opp = load_single_opportunity(db, ctx.actor, company, id)?;
        let customers = load_customers_map(db, &opp.company)?;
        Ok(hydrate_opportunity(&opp, &customers, ctx.members))
    }

    pub fn create_opportunity(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        req: CreateOpportunityRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "create_opportunity")?;

        let title = req.title.trim().to_string();
        if title.is_empty() {
            return Err(ErpError::Validation("opportunity title cannot be empty".into()));
        }
        let customer = load_customer_for_company(db, &company, &req.customer_id, true)?;

        let stage = match trim_opt(req.stage.as_deref()) {
            Some(raw) => parse_stage(&raw)?,
            None => "lead",
        };
        if req.amount < Decimal::ZERO {
            return Err(ErpError::Validation(
                "opportunity amount cannot be negative".into(),
            ));
        }
        let amount = round_2dp(req.amount);

        let probability_pct: u8 = match req.probability_pct {
            Some(p) if (0..=100).contains(&p) => p as u8,
            Some(_) => {
                return Err(ErpError::Validation(
                    "probability_pct must be between 0 and 100".into(),
                ));
            }
            None => default_probability_for_stage(stage),
        };

        let expected_close_date = match trim_opt(req.expected_close_date.as_deref()) {
            Some(raw) => parse_naive_date(&raw, "expected_close_date")?,
            None => today_utc() + Duration::days(30),
        };
        let currency = match trim_opt(req.currency.as_deref()) {
            Some(raw) => Currency::new(&raw)?.as_str().to_string(),
            None => load_company_currency(db, &company).as_str().to_string(),
        };

        let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
            Some(raw) => {
                let m = find_active_member(ctx.members, &raw)?;
                (m.user_id.clone(), Some(m.display_name.clone()))
            }
            None => (ctx.actor.id.clone(), Some(ctx.actor.display_name.clone())),
        };

        let seq = db.next_sequence(&format!("OPP-{}", company.as_str()))?;
        let id = format!("OPP-{seq:05}");
        let payload = OpportunityCreatedPayload {
            id: id.clone(),
            title,
            customer_id: customer.data.id.as_str().to_string(),
            stage: stage.to_string(),
            amount,
            currency,
            probability_pct,
            expected_close_date,
            owner_user_id,
            owner_display_name,
            quote_id: trim_opt(req.quote_id.as_deref()),
            sales_order_id: trim_opt(req.sales_order_id.as_deref()),
            next_step: trim_opt(req.next_step.as_deref()),
            loss_reason: trim_opt(req.loss_reason.as_deref()),
            notes: trim_opt(req.notes.as_deref()),
            created_by: ctx.actor.id.clone(),
            created_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_OPPORTUNITY,
            &id,
            EV_OPP_CREATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let opp = load_single_opportunity(db, ctx.actor, Some(company.as_str()), &id)?;
        let customers = load_customers_map(db, &company)?;
        Ok(hydrate_opportunity(&opp, &customers, ctx.members))
    }

    pub fn update_opportunity(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        req: UpdateOpportunityRequest,
    ) -> ErpResult<Value> {
        let existing = load_single_opportunity(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_scope(ctx.actor, &company, None, "update_opportunity")?;

        let title = match req.title {
            Some(t) => {
                let trimmed = t.trim().to_string();
                if trimmed.is_empty() {
                    return Err(ErpError::Validation("opportunity title cannot be empty".into()));
                }
                Some(trimmed)
            }
            None => None,
        };
        let stage = trim_opt(req.stage.as_deref())
            .as_deref()
            .map(parse_stage)
            .transpose()?
            .map(ToString::to_string);
        let amount = match req.amount {
            Some(a) if a < Decimal::ZERO => {
                return Err(ErpError::Validation(
                    "opportunity amount cannot be negative".into(),
                ));
            }
            Some(a) => Some(round_2dp(a)),
            None => None,
        };
        let probability_pct = match req.probability_pct {
            Some(p) if (0..=100).contains(&p) => Some(p as u8),
            Some(_) => {
                return Err(ErpError::Validation(
                    "probability_pct must be between 0 and 100".into(),
                ));
            }
            None => stage.as_deref().map(default_probability_for_stage),
        };
        let expected_close_date = trim_opt(req.expected_close_date.as_deref())
            .as_deref()
            .map(|r| parse_naive_date(r, "expected_close_date"))
            .transpose()?;

        let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
            Some(raw) => {
                let m = find_active_member(ctx.members, &raw)?;
                (Some(m.user_id.clone()), Some(m.display_name.clone()))
            }
            None => (None, None),
        };

        let (quote_id_changed, quote_id) = split_patch(req.quote_id);
        let (sales_order_id_changed, sales_order_id) = split_patch(req.sales_order_id);
        let (next_step_changed, next_step) = split_patch(req.next_step);
        let (loss_reason_changed, loss_reason) = split_patch(req.loss_reason);
        let (notes_changed, notes) = split_patch(req.notes);

        let payload = OpportunityUpdatedPayload {
            id: existing.id.clone(),
            title,
            stage,
            amount,
            probability_pct,
            expected_close_date,
            owner_user_id,
            owner_display_name,
            quote_id_changed,
            quote_id,
            sales_order_id_changed,
            sales_order_id,
            next_step_changed,
            next_step,
            loss_reason_changed,
            loss_reason,
            notes_changed,
            notes,
            updated_by: ctx.actor.id.clone(),
            updated_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_OPPORTUNITY,
            &existing.id,
            EV_OPP_UPDATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_opportunity(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        let customers = load_customers_map(db, &company)?;
        Ok(hydrate_opportunity(&updated, &customers, ctx.members))
    }

    pub fn pipeline_forecast(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        company_opt: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company_opt)?;
        ensure_scope(ctx.actor, &company, None, "read_forecast")?;

        let opps: Vec<OpportunityState> = load_company_opportunities(db, &company)?
            .into_values()
            .collect();

        let mut total_unweighted = Decimal::ZERO;
        let mut total_weighted = Decimal::ZERO;
        let mut closed_won_total = Decimal::ZERO;
        let mut closed_lost_total = Decimal::ZERO;
        let mut open_count = 0usize;

        let mut stage_agg: BTreeMap<String, (usize, Decimal, Decimal)> = BTreeMap::new();
        for &s in OPPORTUNITY_STAGES {
            stage_agg.insert(s.to_string(), (0, Decimal::ZERO, Decimal::ZERO));
        }
        let mut month_agg: BTreeMap<String, (usize, Decimal, Decimal, Decimal)> = BTreeMap::new();
        let mut owner_agg: BTreeMap<String, (Option<String>, usize, Decimal, Decimal, Decimal)> =
            BTreeMap::new();

        for opp in &opps {
            let weighted = opp.weighted_amount();
            let entry_s = stage_agg
                .entry(opp.stage.clone())
                .or_insert((0, Decimal::ZERO, Decimal::ZERO));
            entry_s.0 += 1;
            entry_s.1 += opp.amount;
            entry_s.2 += weighted;

            let month_key = opp.expected_close_date.format("%Y-%m").to_string();
            let entry_m = month_agg
                .entry(month_key)
                .or_insert((0, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
            let entry_o = owner_agg.entry(opp.owner_user_id.clone()).or_insert((
                opp.owner_display_name.clone(),
                0,
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
            ));

            if opp.stage == "closed_won" {
                closed_won_total += opp.amount;
                entry_m.3 += opp.amount;
                entry_o.4 += opp.amount;
            } else if opp.stage == "closed_lost" {
                closed_lost_total += opp.amount;
            } else {
                open_count += 1;
                total_unweighted += opp.amount;
                total_weighted += weighted;
                entry_m.0 += 1;
                entry_m.1 += opp.amount;
                entry_m.2 += weighted;
                entry_o.1 += 1;
                entry_o.2 += opp.amount;
                entry_o.3 += weighted;
            }
        }

        let by_stage: Vec<Value> = OPPORTUNITY_STAGES
            .iter()
            .map(|&s| {
                let (count, unw, w) = stage_agg
                    .get(s)
                    .copied()
                    .unwrap_or((0, Decimal::ZERO, Decimal::ZERO));
                json!({
                    "stage": s,
                    "count": count,
                    "unweighted_total": fmt_2dp(unw),
                    "weighted_total": fmt_2dp(w),
                })
            })
            .collect();

        let by_month: Vec<Value> = month_agg
            .into_iter()
            .map(|(month, (open_cnt, unw, w, won))| {
                json!({
                    "month": month,
                    "open_count": open_cnt,
                    "unweighted_total": fmt_2dp(unw),
                    "weighted_total": fmt_2dp(w),
                    "closed_won_total": fmt_2dp(won),
                })
            })
            .collect();

        let by_owner: Vec<Value> = owner_agg
            .into_iter()
            .map(|(uid, (fallback_name, open_cnt, unw, w, won))| {
                let (owner_name, owner_email) =
                    resolve_member_display(ctx.members, &uid, fallback_name.as_deref());
                json!({
                    "owner_user_id": uid,
                    "owner_name": owner_name,
                    "owner_email": owner_email,
                    "open_count": open_cnt,
                    "unweighted_total": fmt_2dp(unw),
                    "weighted_total": fmt_2dp(w),
                    "closed_won_total": fmt_2dp(won),
                })
            })
            .collect();

        Ok(json!({
            "company": company.as_str(),
            "open_count": open_count,
            "total_count": opps.len(),
            "total_unweighted": fmt_2dp(total_unweighted),
            "total_weighted": fmt_2dp(total_weighted),
            "closed_won_total": fmt_2dp(closed_won_total),
            "closed_lost_total": fmt_2dp(closed_lost_total),
            "by_stage": by_stage,
            "by_month": by_month,
            "by_owner": by_owner,
        }))
    }
}

fn split_patch(val: Option<Option<String>>) -> (bool, Option<String>) {
    match val {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    }
}

fn replay_opportunities(events: Vec<EventEnvelope>) -> BTreeMap<String, OpportunityState> {
    let mut map = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_OPP_CREATED => {
                if let Ok(p) = serde_json::from_value::<OpportunityCreatedPayload>(ev.payload) {
                    let closed_at = is_closed_stage(&p.stage).then_some(p.created_at);
                    map.insert(
                        p.id.clone(),
                        OpportunityState {
                            id: p.id,
                            company: ev.company,
                            title: p.title,
                            customer_id: p.customer_id,
                            stage: p.stage,
                            amount: round_2dp(p.amount),
                            currency: p.currency,
                            probability_pct: p.probability_pct,
                            expected_close_date: p.expected_close_date,
                            owner_user_id: p.owner_user_id,
                            owner_display_name: p.owner_display_name,
                            quote_id: p.quote_id,
                            sales_order_id: p.sales_order_id,
                            next_step: p.next_step,
                            loss_reason: p.loss_reason,
                            notes: p.notes,
                            created_by: p.created_by,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                            closed_at,
                        },
                    );
                }
            }
            EV_OPP_UPDATED => {
                if let Ok(p) = serde_json::from_value::<OpportunityUpdatedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    if let Some(t) = p.title {
                        st.title = t;
                    }
                    if let Some(s) = p.stage {
                        if is_closed_stage(&s) && st.closed_at.is_none() {
                            st.closed_at = Some(p.updated_at);
                        } else if !is_closed_stage(&s) {
                            st.closed_at = None;
                        }
                        st.stage = s;
                    }
                    if let Some(a) = p.amount {
                        st.amount = round_2dp(a);
                    }
                    if let Some(prob) = p.probability_pct {
                        st.probability_pct = prob;
                    }
                    if let Some(dt) = p.expected_close_date {
                        st.expected_close_date = dt;
                    }
                    if let Some(owner) = p.owner_user_id {
                        st.owner_user_id = owner;
                        st.owner_display_name = p.owner_display_name;
                    }
                    if p.quote_id_changed {
                        st.quote_id = p.quote_id;
                    }
                    if p.sales_order_id_changed {
                        st.sales_order_id = p.sales_order_id;
                    }
                    if p.next_step_changed {
                        st.next_step = p.next_step;
                    }
                    if p.loss_reason_changed {
                        st.loss_reason = p.loss_reason;
                    }
                    if p.notes_changed {
                        st.notes = p.notes;
                    }
                    st.updated_at = p.updated_at;
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_opportunities(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, OpportunityState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
        ..Default::default()
    })?;
    Ok(replay_opportunities(events))
}

fn load_single_opportunity(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<OpportunityState> {
    let trimmed = id.trim();
    let preferred = resolve_company(db, actor, requested_company)?;
    let evs = db.query(&EventFilter {
        company: Some(preferred),
        aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    if let Some(opp) = replay_opportunities(evs).remove(trimmed) {
        ensure_scope(actor, &opp.company, None, "read_opportunity")?;
        return Ok(opp);
    }
    if requested_company.is_none() {
        let all = db.query(&EventFilter {
            aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })?;
        if let Some(opp) = replay_opportunities(all).remove(trimmed) {
            ensure_scope(actor, &opp.company, None, "read_opportunity")?;
            return Ok(opp);
        }
    }
    Err(ErpError::NotFound(format!(
        "opportunity '{trimmed}' was not found"
    )))
}

fn hydrate_opportunity(
    opp: &OpportunityState,
    customers: &BTreeMap<String, CustomerRecord>,
    members: &[MemberInfo],
) -> Value {
    let (owner_name, owner_email) =
        resolve_member_display(members, &opp.owner_user_id, opp.owner_display_name.as_deref());
    let customer_name = customers
        .get(&opp.customer_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| opp.customer_id.clone());
    json!({
        "id": opp.id,
        "company": opp.company.as_str(),
        "title": opp.title,
        "customer_id": opp.customer_id,
        "customer_name": customer_name,
        "stage": opp.stage,
        "is_closed": is_closed_stage(&opp.stage),
        "amount": fmt_2dp(opp.amount),
        "weighted_amount": fmt_2dp(opp.weighted_amount()),
        "currency": opp.currency,
        "probability_pct": opp.probability_pct,
        "expected_close_date": opp.expected_close_date,
        "owner_user_id": opp.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email,
        "quote_id": opp.quote_id,
        "sales_order_id": opp.sales_order_id,
        "next_step": opp.next_step,
        "loss_reason": opp.loss_reason,
        "notes": opp.notes,
        "created_by": opp.created_by,
        "created_at": opp.created_at,
        "updated_at": opp.updated_at,
        "closed_at": opp.closed_at,
    })
}

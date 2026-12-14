//! Tenant-scoped Plant Maintenance breakdown reporting, resolution, and outage listing.

use bomcad_erp_core::{Actor, ErpError, EventEnvelope, EventStore, Permission, PlantId};
use bomcad_ledger::inventory_service::{
    LedgerCaller, LedgerServiceError, default_plant_for_company, enforce_read, enforce_write,
    resolve_company_code,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

pub const PERMS_MAINTENANCE_WRITE: &[Permission] = &[Permission::ReleaseProduction];

/// Verified tenant caller context for maintenance breakdown operations.
#[derive(Clone, Copy)]
pub struct MaintenanceCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> MaintenanceCaller<'a> {
    fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful maintenance service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct MaintenanceOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

/// Domain errors returned by maintenance breakdown workflows.
#[derive(Debug, Error)]
pub enum MaintenanceServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for MaintenanceServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type MaintenanceServiceResult<T> = Result<T, MaintenanceServiceError>;

#[derive(Debug, Default, Deserialize)]
pub struct ListBreakdownsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub active_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ReportBreakdownRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "breakdown_id", alias = "id")]
    pub order_id: Option<String>,
    #[serde(default)]
    pub equipment_id: Option<String>,
    pub work_center_id: String,
    pub description: String,
    #[serde(default)]
    pub failure_mode: Option<String>,
    #[serde(default, alias = "start_date", alias = "scheduled_start")]
    pub reported_date: Option<NaiveDate>,
    #[serde(default, alias = "end_date", alias = "scheduled_end")]
    pub estimated_repair_end: Option<NaiveDate>,
    #[serde(default)]
    pub estimated_downtime_minutes: Option<u32>,
    #[serde(default)]
    pub duration_hours: Option<Decimal>,
    #[serde(default)]
    pub waiting_for_parts: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResolveBreakdownRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub resolved_date: Option<NaiveDate>,
    #[serde(default)]
    pub actual_downtime_minutes: Option<u32>,
    #[serde(default)]
    pub root_cause: Option<String>,
    #[serde(default)]
    pub resolution: Option<String>,
}

pub fn list_breakdowns(
    db: &TenantDb,
    caller: MaintenanceCaller<'_>,
    query: &ListBreakdownsQuery,
) -> MaintenanceServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !caller.actor.can_access_scope(&company, Some(&pid)) {
            return Err(MaintenanceServiceError::Forbidden(format!(
                "access denied for plant '{pl}'"
            )));
        }
    }

    let rows = db.query_pm_outages(&company, plant_filter, query.active_only.unwrap_or(false))?;
    let visible: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            row.plant.trim().is_empty()
                || caller
                    .actor
                    .can_access_scope(&company, Some(&PlantId::new(&row.plant)))
        })
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "breakdowns": visible,
    }))
}

pub fn report_breakdown(
    db: &TenantDb,
    caller: MaintenanceCaller<'_>,
    req: ReportBreakdownRequest,
) -> MaintenanceServiceResult<MaintenanceOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write(
        lcaller,
        &company,
        Some(&plant),
        Permission::ReleaseProduction,
    )?;

    let work_center_id = req.work_center_id.trim();
    if work_center_id.is_empty() {
        return Err(MaintenanceServiceError::Validation(
            "work_center_id must not be empty".into(),
        ));
    }
    let description = req.description.trim();
    if description.is_empty() {
        return Err(MaintenanceServiceError::Validation(
            "description must not be empty".into(),
        ));
    }
    let equipment_id = req
        .equipment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(work_center_id)
        .to_string();

    let reported_date = req
        .reported_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let estimated_repair_end = req.estimated_repair_end.unwrap_or(reported_date);
    if estimated_repair_end < reported_date {
        return Err(MaintenanceServiceError::Validation(
            "estimated_repair_end cannot precede reported_date".into(),
        ));
    }

    let downtime_mins = match (req.estimated_downtime_minutes, req.duration_hours) {
        (Some(m), _) => m,
        (None, Some(hrs)) => {
            if hrs < Decimal::ZERO {
                return Err(MaintenanceServiceError::Validation(
                    "duration_hours cannot be negative".into(),
                ));
            }
            (hrs * Decimal::from(60))
                .round()
                .to_string()
                .parse::<u32>()
                .unwrap_or(480)
        }
        (None, None) => {
            let days = ((estimated_repair_end - reported_date).num_days() + 1).max(1) as u32;
            days.saturating_mul(480)
        }
    };
    let duration_hours = (Decimal::from(downtime_mins) / Decimal::from(60)).round_dp(2);

    let order_id = match req
        .order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => {
            let seq = db.next_sequence(&format!("PM-BD-{}", company.as_str()))?;
            format!("PM-BD-{}-{seq:04}", reported_date.format("%Y"))
        }
    };

    let existing = db.query_pm_outages(&company, None, false)?;
    if existing.iter().any(|o| o.outage_id == order_id) {
        return Err(MaintenanceServiceError::Conflict(format!(
            "breakdown order '{order_id}' already exists"
        )));
    }

    let status_str = if req.waiting_for_parts {
        "waiting_parts"
    } else {
        "in_progress"
    };
    let failure_mode = req
        .failure_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unplanned Breakdown");

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &caller.actor.id,
        "pm",
        "pm",
        &order_id,
        "pm.breakdown_reported",
        json!({
            "order": {
                "order_id": order_id,
                "company": company.as_str(),
                "plant": plant.as_str(),
                "equipment_id": equipment_id,
                "work_center_id": work_center_id,
                "kind": "breakdown",
                "status": status_str,
                "scheduled_start": reported_date.to_string(),
                "scheduled_end": estimated_repair_end.to_string(),
                "actual_start": reported_date.to_string(),
                "estimated_downtime_minutes": downtime_mins,
                "duration_hours": duration_hours.to_string(),
                "description": description,
                "failure_mode": failure_mode,
                "created_by": caller.actor.id,
            }
        }),
    );

    let appended = db.append(&[ev])?;
    let seq = appended.first().and_then(|e| e.seq);
    let event_id = appended.first().map(|e| e.id.to_string());

    Ok(MaintenanceOutcome {
        data: json!({
            "order_id": order_id,
            "company": company.as_str(),
            "plant": plant.as_str(),
            "equipment_id": equipment_id,
            "work_center_id": work_center_id,
            "status": status_str,
            "active": true,
            "scheduled_start": reported_date.to_string(),
            "scheduled_end": estimated_repair_end.to_string(),
            "estimated_downtime_minutes": downtime_mins,
            "duration_hours": duration_hours.to_string(),
            "description": description,
            "failure_mode": failure_mode,
            "event_id": event_id,
            "seq": seq,
        }),
        notify_event: Some(json!({
            "event": "pm.breakdown_reported",
            "kind": "pm.breakdown_reported",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "order_id": order_id,
            "equipment_id": equipment_id,
            "work_center_id": work_center_id,
            "status": status_str,
            "scheduled_start": reported_date.to_string(),
            "scheduled_end": estimated_repair_end.to_string(),
            "actor": caller.actor.id,
        })),
    })
}

pub fn resolve_breakdown(
    db: &TenantDb,
    caller: MaintenanceCaller<'_>,
    breakdown_id: &str,
    req: ResolveBreakdownRequest,
) -> MaintenanceServiceResult<MaintenanceOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    if caller.is_agent {
        return Err(MaintenanceServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }

    let id = breakdown_id.trim();
    if id.is_empty() {
        return Err(MaintenanceServiceError::Validation(
            "breakdown id must not be empty".into(),
        ));
    }

    let outages = db.query_pm_outages(&company, None, false)?;
    let Some(existing) = outages.into_iter().find(|o| o.outage_id == id) else {
        return Err(MaintenanceServiceError::NotFound(format!(
            "breakdown '{id}' not found for company '{}'",
            company.as_str()
        )));
    };

    let breakdown_plant = if existing.plant.trim().is_empty() {
        default_plant_for_company(db, &company)?
    } else {
        PlantId::new(&existing.plant)
    };
    enforce_write(
        lcaller,
        &company,
        Some(&breakdown_plant),
        Permission::ReleaseProduction,
    )?;

    if !existing.active {
        return Err(MaintenanceServiceError::Conflict(format!(
            "breakdown '{id}' is already resolved"
        )));
    }

    let resolved_date = req.resolved_date.unwrap_or_else(|| Utc::now().date_naive());
    let actual_downtime_minutes = req.actual_downtime_minutes.unwrap_or_else(|| {
        existing
            .duration_hours_str
            .parse::<Decimal>()
            .ok()
            .and_then(|h| (h * Decimal::from(60)).round().to_string().parse::<u32>().ok())
            .unwrap_or(0)
    });
    let resolution = req
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Completed")
        .to_string();

    let ev_completed = EventEnvelope::new(
        company.clone(),
        Some(breakdown_plant.clone()),
        &caller.actor.id,
        "pm",
        "pm",
        id,
        "pm.order_completed",
        json!({
            "order_id": id,
            "completion_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "root_cause": req.root_cause,
        }),
    );
    let ev_resolved = EventEnvelope::new(
        company.clone(),
        Some(breakdown_plant.clone()),
        &caller.actor.id,
        "pm",
        "pm",
        id,
        "pm.breakdown_resolved",
        json!({
            "order_id": id,
            "equipment_id": existing.equipment_id,
            "work_center_id": existing.work_center_id,
            "resolved_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "root_cause": req.root_cause,
            "resolution": resolution,
        }),
    );

    let appended = db.append(&[ev_completed, ev_resolved])?;
    let last_seq = appended.last().and_then(|e| e.seq);

    Ok(MaintenanceOutcome {
        data: json!({
            "order_id": id,
            "company": company.as_str(),
            "plant": breakdown_plant.as_str(),
            "equipment_id": existing.equipment_id,
            "work_center_id": existing.work_center_id,
            "status": "resolved",
            "active": false,
            "resolved_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "root_cause": req.root_cause,
            "resolution": resolution,
            "seq": last_seq,
        }),
        notify_event: Some(json!({
            "event": "pm.breakdown_resolved",
            "kind": "pm.breakdown_resolved",
            "company": company.as_str(),
            "plant": breakdown_plant.as_str(),
            "order_id": id,
            "equipment_id": existing.equipment_id,
            "work_center_id": existing.work_center_id,
            "resolved_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "resolution": resolution,
            "actor": caller.actor.id,
        })),
    })
}

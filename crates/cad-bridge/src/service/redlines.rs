//! 2D engineering drawing balloons, revision redlines, and revision comparison.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, ErpResult, EventEnvelope, EventFilter, EventStore};
use bomcad_ledger::inventory_service::{enforce_read, resolve_company_code};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb, TenantFileRow};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    CAD_WRITER_ID, CadCaller, CadOutcome, CadServiceError, CadServiceResult, CompanyOnlyQuery,
    enforce_pdm_write, load_tenant_file_row,
};

const DEFAULT_REDLINE_COLOR: &str = "#dc2626";

fn default_page_one() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
pub struct UpsertDrawingBalloonRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub characteristic_id: Option<String>,
    #[serde(default)]
    pub balloon_no: Option<u32>,
    #[serde(default = "default_page_one")]
    pub page: u32,
    pub x_pct: f64,
    pub y_pct: f64,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawingRedlineRecord {
    pub redline_id: String,
    pub file_id: String,
    pub company: String,
    pub kind: String,
    pub page: u32,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub text: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub characteristic_no: Option<u32>,
    pub status: String,
    pub author_id: String,
    pub author_name: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DrawingRedlinesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateDrawingRedlineRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub kind: String,
    #[serde(default = "default_page_one")]
    pub page: u32,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub points: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub label: Option<String>,
    pub text: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub characteristic_no: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateDrawingRedlineRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub points: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub characteristic_no: Option<u32>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub resolution_note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CompareDrawingsQuery {
    #[serde(default)]
    pub company: Option<String>,
    pub before_file_id: String,
    pub after_file_id: String,
}

fn normalize_redline_kind(raw: &str) -> CadServiceResult<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "callout" => Ok("callout".to_string()),
        "revision_cloud" => Ok("revision_cloud".to_string()),
        "note" => Ok("note".to_string()),
        "dimension_mark" => Ok("dimension_mark".to_string()),
        other => Err(CadServiceError::Validation(format!(
            "unsupported redline kind '{other}'; expected callout, revision_cloud, note, or dimension_mark"
        ))),
    }
}

fn normalize_redline_status(raw: &str) -> CadServiceResult<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" => Ok("open".to_string()),
        "resolved" => Ok("resolved".to_string()),
        other => Err(CadServiceError::Validation(format!(
            "unsupported redline status '{other}'; expected open or resolved"
        ))),
    }
}

fn validate_normalized_coord(val: f64, field: &str) -> CadServiceResult<()> {
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(CadServiceError::Validation(format!(
            "'{field}' must be a finite normalized coordinate between 0.0 and 1.0"
        )));
    }
    Ok(())
}

fn validate_redline_points(points: &[[f64; 2]]) -> CadServiceResult<()> {
    for (idx, pt) in points.iter().enumerate() {
        if !pt[0].is_finite()
            || !pt[1].is_finite()
            || !(0.0..=1.0).contains(&pt[0])
            || !(0.0..=1.0).contains(&pt[1])
        {
            return Err(CadServiceError::Validation(format!(
                "points[{idx}] must contain finite normalized coordinates between 0.0 and 1.0"
            )));
        }
    }
    Ok(())
}

/// Replays active drawing redline annotations for `file_id`, resolving human author
/// and resolver display names via `resolve_actor`.
pub fn replay_file_redlines(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
    resolve_actor: &dyn Fn(&str, Option<&str>) -> String,
) -> ErpResult<Vec<DrawingRedlineRecord>> {
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("file".to_string()),
        aggregate_id: Some(file_id.to_string()),
        ..Default::default()
    })?;
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    let mut order: Vec<String> = Vec::new();
    let mut by_id: BTreeMap<String, DrawingRedlineRecord> = BTreeMap::new();

    for ev in events {
        match ev.event_type.as_str() {
            "drawing.redline_added" => {
                let raw_val = ev.payload.get("redline").unwrap_or(&ev.payload);
                if let Ok(mut rec) = serde_json::from_value::<DrawingRedlineRecord>(raw_val.clone())
                {
                    rec.author_name = resolve_actor(&rec.author_id, Some(&rec.author_name));
                    if let Some(ref r_by) = rec.resolved_by {
                        rec.resolved_by_name =
                            Some(resolve_actor(r_by, rec.resolved_by_name.as_deref()));
                    }
                    if !by_id.contains_key(&rec.redline_id) {
                        order.push(rec.redline_id.clone());
                    }
                    by_id.insert(rec.redline_id.clone(), rec);
                }
            }
            "drawing.redline_updated" => {
                let raw_val = ev.payload.get("redline").unwrap_or(&ev.payload);
                if let Ok(mut rec) = serde_json::from_value::<DrawingRedlineRecord>(raw_val.clone())
                {
                    if let Some(existing) = by_id.get(&rec.redline_id) {
                        rec.author_id = existing.author_id.clone();
                        rec.created_at = existing.created_at.clone();
                    } else {
                        order.push(rec.redline_id.clone());
                    }
                    rec.author_name = resolve_actor(&rec.author_id, Some(&rec.author_name));
                    if let Some(ref r_by) = rec.resolved_by {
                        rec.resolved_by_name =
                            Some(resolve_actor(r_by, rec.resolved_by_name.as_deref()));
                    }
                    by_id.insert(rec.redline_id.clone(), rec);
                }
            }
            "drawing.redline_deleted" => {
                if let Some(id) = ev.payload.get("redline_id").and_then(Value::as_str) {
                    by_id.remove(id);
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::with_capacity(by_id.len());
    for id in order {
        if let Some(rec) = by_id.remove(&id) {
            out.push(rec);
        }
    }
    Ok(out)
}

pub fn list_balloons(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let balloons = db.list_drawing_balloons(&company, file_id)?;
    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "balloons": balloons,
    })))
}

pub fn upsert_balloon(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: UpsertDrawingBalloonRequest,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let label = req.label.trim();
    if label.is_empty() {
        return Err(CadServiceError::Validation(
            "balloon label must not be empty".into(),
        ));
    }
    if !req.x_pct.is_finite()
        || !req.y_pct.is_finite()
        || !(0.0..=100.0).contains(&req.x_pct)
        || !(0.0..=100.0).contains(&req.y_pct)
    {
        return Err(CadServiceError::Validation(
            "x_pct and y_pct must be finite percentages between 0 and 100".into(),
        ));
    }

    let existing = db.list_drawing_balloons(&company, file_id)?;
    let balloon_no = req
        .balloon_no
        .unwrap_or_else(|| existing.iter().map(|b| b.balloon_no).max().unwrap_or(0) + 1);
    let balloon_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("BLN-{}", Uuid::now_v7()));

    let row = DrawingBalloonRow {
        id: balloon_id,
        file_id: file_id.to_string(),
        company: company.clone(),
        plan_id: req
            .plan_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        characteristic_id: req
            .characteristic_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        balloon_no,
        page: req.page.max(1),
        x_pct: req.x_pct,
        y_pct: req.y_pct,
        label: label.to_string(),
        created_at: Utc::now().to_rfc3339(),
    };

    db.upsert_drawing_balloon(&row)?;
    Ok(CadOutcome::ok(json!({ "balloon": row })))
}

pub fn delete_balloon(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    balloon_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let existing = db.list_drawing_balloons(&company, file_id)?;
    if !existing.iter().any(|b| b.id == balloon_id) {
        return Err(CadServiceError::NotFound(format!(
            "drawing balloon '{balloon_id}' not found on file '{file_id}'"
        )));
    }
    let deleted = db.delete_drawing_balloon(balloon_id)?;
    Ok(CadOutcome::ok(json!({
        "deleted": deleted,
        "file_id": file_id,
        "balloon_id": balloon_id,
    })))
}

pub fn list_redlines(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &DrawingRedlinesQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let file_row = load_tenant_file_row(db, &company, file_id)?;
    let status_filter = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(normalize_redline_status(raw)?),
        None => None,
    };
    let kind_filter = match query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(normalize_redline_kind(raw)?),
        None => None,
    };
    let eco_filter = query
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let all_redlines = replay_file_redlines(db, &company, file_id, &resolve_actor)?;
    let filtered: Vec<DrawingRedlineRecord> = all_redlines
        .into_iter()
        .filter(|r| query.page.is_none_or(|p| r.page == p))
        .filter(|r| status_filter.as_deref().is_none_or(|st| r.status == st))
        .filter(|r| kind_filter.as_deref().is_none_or(|k| r.kind == k))
        .filter(|r| {
            eco_filter
                .as_deref()
                .is_none_or(|eid| r.eco_id.as_deref() == Some(eid))
        })
        .collect();

    let open_count = filtered.iter().filter(|r| r.status == "open").count();
    let resolved_count = filtered.iter().filter(|r| r.status == "resolved").count();

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": file_row.file_id,
        "filename": file_row.filename,
        "revision": file_row.revision,
        "total": filtered.len(),
        "open_count": open_count,
        "resolved_count": resolved_count,
        "redlines": filtered,
    })))
}

pub fn create_redline(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
    req: CreateDrawingRedlineRequest,
) -> CadServiceResult<CadOutcome> {
    let company_hint = req.company.as_deref().or(query.company.as_deref());
    let company = resolve_company_code(db, caller.actor, company_hint)?;
    enforce_pdm_write(caller, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;

    let kind = normalize_redline_kind(&req.kind)?;
    if req.page == 0 {
        return Err(CadServiceError::Validation("page must be >= 1".into()));
    }
    validate_normalized_coord(req.x, "x")?;
    validate_normalized_coord(req.y, "y")?;
    if let Some(w) = req.width {
        validate_normalized_coord(w, "width")?;
    }
    if let Some(h) = req.height {
        validate_normalized_coord(h, "height")?;
    }
    if let Some(ref pts) = req.points {
        validate_redline_points(pts)?;
    }
    let text = req.text.trim();
    if text.is_empty() {
        return Err(CadServiceError::Validation(
            "redline text must not be empty".into(),
        ));
    }
    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let color = req
        .color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REDLINE_COLOR)
        .to_string();
    let eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let now = Utc::now().to_rfc3339();
    let author_name = caller.resolve_actor_display_name(caller.user_id, Some(caller.display_name));
    let record = DrawingRedlineRecord {
        redline_id: format!("RDL-{}", Uuid::now_v7()),
        file_id: file_id.to_string(),
        company: company.as_str().to_string(),
        kind,
        page: req.page,
        x: req.x,
        y: req.y,
        width: req.width,
        height: req.height,
        points: req.points,
        label,
        text: text.to_string(),
        color,
        eco_id,
        characteristic_no: req.characteristic_no,
        status: "open".to_string(),
        author_id: caller.user_id.to_string(),
        author_name: author_name.clone(),
        created_at: now.clone(),
        updated_at: now,
        resolved_by: None,
        resolved_by_name: None,
        resolved_at: None,
        resolution_note: None,
    };

    let payload = serde_json::to_value(&record)
        .map_err(|e| CadServiceError::Internal(format!("serializing drawing redline: {e}")))?;
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "drawing.redline_added",
        payload,
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "drawing.redline_added",
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": record.redline_id,
        "eco_id": record.eco_id,
        "actor": caller.user_id,
        "actor_name": author_name,
    });
    Ok(CadOutcome::with_event(
        json!({
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": record.redline_id,
            "redline": record,
        }),
        event,
    ))
}

pub fn patch_redline(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    redline_id: &str,
    query: &CompanyOnlyQuery,
    req: UpdateDrawingRedlineRequest,
) -> CadServiceResult<CadOutcome> {
    let company_hint = req.company.as_deref().or(query.company.as_deref());
    let company = resolve_company_code(db, caller.actor, company_hint)?;
    enforce_pdm_write(caller, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let mut current = replay_file_redlines(db, &company, file_id, &resolve_actor)?
        .into_iter()
        .find(|r| r.redline_id == redline_id)
        .ok_or_else(|| {
            CadServiceError::NotFound(format!(
                "drawing redline '{redline_id}' not found on file '{file_id}'"
            ))
        })?;

    if let Some(ref raw_kind) = req.kind {
        current.kind = normalize_redline_kind(raw_kind)?;
    }
    if let Some(page) = req.page {
        if page == 0 {
            return Err(CadServiceError::Validation("page must be >= 1".into()));
        }
        current.page = page;
    }
    if let Some(x) = req.x {
        validate_normalized_coord(x, "x")?;
        current.x = x;
    }
    if let Some(y) = req.y {
        validate_normalized_coord(y, "y")?;
        current.y = y;
    }
    if let Some(w) = req.width {
        validate_normalized_coord(w, "width")?;
        current.width = Some(w);
    }
    if let Some(h) = req.height {
        validate_normalized_coord(h, "height")?;
        current.height = Some(h);
    }
    if let Some(ref pts) = req.points {
        validate_redline_points(pts)?;
        current.points = Some(pts.clone());
    }
    if let Some(ref raw_text) = req.text {
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            return Err(CadServiceError::Validation(
                "redline text must not be empty".into(),
            ));
        }
        current.text = trimmed.to_string();
    }
    if let Some(ref raw_label) = req.label {
        let trimmed = raw_label.trim();
        current.label = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ref raw_color) = req.color {
        let trimmed = raw_color.trim();
        if trimmed.is_empty() {
            return Err(CadServiceError::Validation(
                "redline color must not be empty".into(),
            ));
        }
        current.color = trimmed.to_string();
    }
    if let Some(ref raw_eco) = req.eco_id {
        let trimmed = raw_eco.trim();
        current.eco_id = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ch_no) = req.characteristic_no {
        current.characteristic_no = Some(ch_no);
    }

    let now = Utc::now().to_rfc3339();
    let actor_name = caller.resolve_actor_display_name(caller.user_id, Some(caller.display_name));

    if let Some(ref raw_status) = req.status {
        let next_status = normalize_redline_status(raw_status)?;
        current.status = next_status.clone();
        if next_status == "resolved" {
            current.resolved_by = Some(caller.user_id.to_string());
            current.resolved_by_name = Some(actor_name.clone());
            current.resolved_at = Some(now.clone());
            if let Some(ref note) = req.resolution_note {
                let trimmed = note.trim();
                current.resolution_note = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
        } else {
            current.resolved_by = None;
            current.resolved_by_name = None;
            current.resolved_at = None;
            current.resolution_note = None;
        }
    } else if let Some(ref note) = req.resolution_note {
        let trimmed = note.trim();
        current.resolution_note = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }

    current.updated_at = now.clone();

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "drawing.redline_updated",
        json!({
            "redline_id": current.redline_id,
            "file_id": file_id,
            "redline": current,
            "updated_by": caller.user_id,
            "updated_by_name": actor_name,
            "updated_at": now,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "drawing.redline_updated",
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": current.redline_id,
        "status": current.status,
        "actor": caller.user_id,
        "actor_name": actor_name,
    });
    Ok(CadOutcome::with_event(
        json!({
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": current.redline_id,
            "redline": current,
        }),
        event,
    ))
}

pub fn delete_redline(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    redline_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let existing = replay_file_redlines(db, &company, file_id, &resolve_actor)?;
    if !existing.iter().any(|r| r.redline_id == redline_id) {
        return Err(CadServiceError::NotFound(format!(
            "drawing redline '{redline_id}' not found on file '{file_id}'"
        )));
    }

    let now = Utc::now().to_rfc3339();
    let actor_name = caller.resolve_actor_display_name(caller.user_id, Some(caller.display_name));
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "drawing.redline_deleted",
        json!({
            "redline_id": redline_id,
            "file_id": file_id,
            "deleted_by": caller.user_id,
            "deleted_by_name": actor_name,
            "deleted_at": now,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "drawing.redline_deleted",
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": redline_id,
        "actor": caller.user_id,
        "actor_name": actor_name,
    });
    Ok(CadOutcome::with_event(
        json!({
            "deleted": true,
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": redline_id,
        }),
        event,
    ))
}

fn drawing_compare_file_meta(row: &TenantFileRow, tenant: &str) -> Value {
    let part_id = row
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    json!({
        "file_id": row.file_id,
        "filename": row.filename,
        "revision": row.revision,
        "sha256": row.sha256,
        "byte_size": row.size_bytes,
        "mime_type": row.mime_type,
        "pdm_state": row.pdm_state,
        "part_id": part_id,
        "content_url": format!("/api/tenants/{tenant}/files/{}", row.file_id),
    })
}

fn format_revision_label(rev: Option<&str>, fallback: &str) -> String {
    match rev.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => {
            if r.to_ascii_lowercase().starts_with("rev ") {
                r.to_string()
            } else {
                format!("Rev {r}")
            }
        }
        None => fallback.to_string(),
    }
}

/// Compares two drawing revisions across SHA-256 content, balloon coordinates/labels,
/// redline status counts, and linked ECO IDs.
pub fn compare_drawings(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    query: &CompareDrawingsQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let before_id = query.before_file_id.trim();
    let after_id = query.after_file_id.trim();
    if before_id.is_empty() || after_id.is_empty() {
        return Err(CadServiceError::Validation(
            "before_file_id and after_file_id query parameters are required".into(),
        ));
    }

    let before_row = load_tenant_file_row(db, &company, before_id)?;
    let after_row = load_tenant_file_row(db, &company, after_id)?;

    let content_changed = before_row.sha256 != after_row.sha256;

    let before_balloons = db.list_drawing_balloons(&company, &before_row.file_id)?;
    let after_balloons = db.list_drawing_balloons(&company, &after_row.file_id)?;

    let before_by_no: BTreeMap<u32, &DrawingBalloonRow> =
        before_balloons.iter().map(|b| (b.balloon_no, b)).collect();
    let after_by_no: BTreeMap<u32, &DrawingBalloonRow> =
        after_balloons.iter().map(|b| (b.balloon_no, b)).collect();

    let mut added: Vec<DrawingBalloonRow> = Vec::new();
    let mut removed: Vec<DrawingBalloonRow> = Vec::new();
    let mut changed: Vec<Value> = Vec::new();
    let mut unchanged_count: usize = 0;

    for (&no, &after_b) in &after_by_no {
        if let Some(&before_b) = before_by_no.get(&no) {
            let mut changed_fields: Vec<&'static str> = Vec::new();
            if before_b.label.trim() != after_b.label.trim() {
                changed_fields.push("label");
            }
            if before_b.characteristic_id != after_b.characteristic_id {
                changed_fields.push("characteristic_id");
            }
            if before_b.plan_id != after_b.plan_id {
                changed_fields.push("plan_id");
            }
            if before_b.page != after_b.page {
                changed_fields.push("page");
            }
            if (before_b.x_pct - after_b.x_pct).abs() > 0.01 {
                changed_fields.push("x_pct");
            }
            if (before_b.y_pct - after_b.y_pct).abs() > 0.01 {
                changed_fields.push("y_pct");
            }
            if changed_fields.is_empty() {
                unchanged_count += 1;
            } else {
                changed.push(json!({
                    "balloon_no": no,
                    "before": before_b,
                    "after": after_b,
                    "changed_fields": changed_fields,
                }));
            }
        } else {
            added.push(after_b.clone());
        }
    }
    for (&no, &before_b) in &before_by_no {
        if !after_by_no.contains_key(&no) {
            removed.push(before_b.clone());
        }
    }

    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let before_redlines = replay_file_redlines(db, &company, &before_row.file_id, &resolve_actor)?;
    let after_redlines = replay_file_redlines(db, &company, &after_row.file_id, &resolve_actor)?;
    let open_before_count = before_redlines
        .iter()
        .filter(|r| r.status == "open")
        .count();
    let open_after_count = after_redlines.iter().filter(|r| r.status == "open").count();
    let resolved_after_count = after_redlines
        .iter()
        .filter(|r| r.status == "resolved")
        .count();

    let mut linked_eco_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref eid) = before_row.eco_id
        && !eid.trim().is_empty()
    {
        linked_eco_ids.insert(eid.trim().to_string());
    }
    if let Some(ref eid) = after_row.eco_id
        && !eid.trim().is_empty()
    {
        linked_eco_ids.insert(eid.trim().to_string());
    }
    for r in before_redlines.iter().chain(after_redlines.iter()) {
        if let Some(ref eid) = r.eco_id
            && !eid.trim().is_empty()
        {
            linked_eco_ids.insert(eid.trim().to_string());
        }
    }
    for eco in db.list_ecos(&company, None, None)? {
        let matches_file = eco.before_file_id.as_deref() == Some(before_row.file_id.as_str())
            || eco.after_file_id.as_deref() == Some(before_row.file_id.as_str())
            || eco.before_file_id.as_deref() == Some(after_row.file_id.as_str())
            || eco.after_file_id.as_deref() == Some(after_row.file_id.as_str());
        if matches_file {
            linked_eco_ids.insert(eco.eco_id);
        }
    }

    let rev_before = format_revision_label(before_row.revision.as_deref(), "Before");
    let rev_after = format_revision_label(after_row.revision.as_deref(), "After");
    let mut summary_parts: Vec<String> = Vec::new();
    if !content_changed {
        summary_parts.push("file content unchanged".to_string());
    }
    if !changed.is_empty() {
        let noun = if changed.len() == 1 {
            "balloon dimension"
        } else {
            "balloon dimensions"
        };
        summary_parts.push(format!("{} {noun} changed", changed.len()));
    }
    if !added.is_empty() {
        let suffix = if changed.is_empty() {
            if added.len() == 1 {
                "balloon added"
            } else {
                "balloons added"
            }
        } else {
            "added"
        };
        summary_parts.push(format!("{} {suffix}", added.len()));
    }
    if !removed.is_empty() {
        let suffix = if changed.is_empty() && added.is_empty() {
            if removed.len() == 1 {
                "balloon removed"
            } else {
                "balloons removed"
            }
        } else {
            "removed"
        };
        summary_parts.push(format!("{} {suffix}", removed.len()));
    }
    if open_after_count > 0 {
        let noun = if open_after_count == 1 {
            "open redline"
        } else {
            "open redlines"
        };
        summary_parts.push(format!("{open_after_count} {noun}"));
    }
    if summary_parts.is_empty() {
        summary_parts.push(if content_changed {
            "drawing content updated with no balloon or redline changes".to_string()
        } else {
            "no drawing differences detected".to_string()
        });
    }
    let summary = format!("{rev_before} -> {rev_after}: {}", summary_parts.join(", "));

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "before": drawing_compare_file_meta(&before_row, caller.tenant),
        "after": drawing_compare_file_meta(&after_row, caller.tenant),
        "content_changed": content_changed,
        "balloon_diff": {
            "added": added,
            "removed": removed,
            "changed": changed,
            "unchanged_count": unchanged_count,
        },
        "redlines": {
            "before": before_redlines,
            "after": after_redlines,
            "open_before_count": open_before_count,
            "open_after_count": open_after_count,
            "resolved_after_count": resolved_after_count,
        },
        "linked_eco_ids": linked_eco_ids.into_iter().collect::<Vec<_>>(),
        "summary": summary,
    })))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use bomcad_erp_core::{Actor, Role};
    use bomcad_master::MasterStore;

    use super::*;
    use crate::service::CadHostRoots;

    fn make_roots() -> CadHostRoots {
        CadHostRoots {
            tenant_dir: PathBuf::from("/tmp/bomcad-cad-redlines-test"),
            tenants_dir: PathBuf::from("/tmp/bomcad-cad-redlines-test"),
            workspace_root: None,
        }
    }

    fn make_caller<'a>(
        actor: &'a Actor,
        is_agent: bool,
        roots: &'a CadHostRoots,
        names: &'a BTreeMap<String, String>,
        resolver: &'a dyn Fn(&str) -> Option<(String, String)>,
    ) -> CadCaller<'a> {
        CadCaller {
            tenant: "test-co",
            user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(),
            actor,
            is_agent,
            host_roots: roots,
            resolve_user: resolver,
            member_names: names,
        }
    }

    #[test]
    fn drawing_balloon_mutations_require_engineering_or_quality_permission() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-DWG-1".into(),
            company: company.clone(),
            filename: "DWG-100.pdf".into(),
            mime_type: "application/pdf".into(),
            sha256: "sha-dwg-1".into(),
            size_bytes: 128,
            storage_rel_path: "files/FILE-DWG-1".into(),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("BRK-100".into()),
            uploaded_by: "eng-1".into(),
            created_at: "2026-06-01T00:00:00Z".into(),
            doc_number: Some("DWG-100".into()),
            revision: Some("A".into()),
            pdm_state: "in_work".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .expect("insert drawing file");

        let roots = make_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let make_req = |id: &str| UpsertDrawingBalloonRequest {
            company: Some("US01".into()),
            id: Some(id.into()),
            plan_id: None,
            characteristic_id: None,
            balloon_no: Some(1),
            page: 1,
            x_pct: 42.0,
            y_pct: 35.0,
            label: "Ø12.00 ±0.05".into(),
        };

        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        upsert_balloon(&db, &eng, "FILE-DWG-1", make_req("BLN-ENG-1"))
            .expect("engineer should upsert drawing balloon");

        let qa_actor = Actor {
            id: "qa-1".into(),
            display_name: "Quinn Quality".into(),
            roles: vec![Role::QualityInspector],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let qa = make_caller(&qa_actor, false, &roots, &names, &resolver);
        upsert_balloon(&db, &qa, "FILE-DWG-1", make_req("BLN-QA-1"))
            .expect("quality inspector should upsert drawing balloon");

        for denied_role in [
            Role::SalesRep,
            Role::Accountant,
            Role::WarehouseOperator,
            Role::Buyer,
            Role::Planner,
            Role::ShopFloorOperator,
            Role::Auditor,
            Role::Agent,
        ] {
            let actor = Actor {
                id: format!("user-{denied_role:?}"),
                display_name: format!("User {denied_role:?}"),
                roles: vec![denied_role],
                allowed_companies: vec![company.clone()],
                allowed_plants: vec![],
            };
            let caller = make_caller(&actor, denied_role == Role::Agent, &roots, &names, &resolver);
            let up_err = upsert_balloon(&db, &caller, "FILE-DWG-1", make_req("BLN-DENIED"))
                .expect_err("unauthorized role must not upsert drawing balloon");
            assert!(
                matches!(up_err, CadServiceError::Forbidden(_)),
                "role {denied_role:?} upsert error={up_err:?}"
            );
            let del_err = delete_balloon(
                &db,
                &caller,
                "FILE-DWG-1",
                "BLN-ENG-1",
                &CompanyOnlyQuery {
                    company: Some("US01".into()),
                },
            )
            .expect_err("unauthorized role must not delete drawing balloon");
            assert!(
                matches!(del_err, CadServiceError::Forbidden(_)),
                "role {denied_role:?} delete error={del_err:?}"
            );
        }

        // Agent token with engineer role is still blocked.
        let eng_agent = make_caller(&eng_actor, true, &roots, &names, &resolver);
        assert!(matches!(
            upsert_balloon(&db, &eng_agent, "FILE-DWG-1", make_req("BLN-AGENT")),
            Err(CadServiceError::Forbidden(_))
        ));

        delete_balloon(
            &db,
            &qa,
            "FILE-DWG-1",
            "BLN-QA-1",
            &CompanyOnlyQuery {
                company: Some("US01".into()),
            },
        )
        .expect("quality inspector should delete drawing balloon");
        delete_balloon(
            &db,
            &eng,
            "FILE-DWG-1",
            "BLN-ENG-1",
            &CompanyOnlyQuery {
                company: Some("US01".into()),
            },
        )
        .expect("engineer should delete drawing balloon");
    }
}

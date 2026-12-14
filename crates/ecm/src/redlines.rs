//! 2D engineering drawing redlines persisted on the per-tenant event stream.

use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, ErpResult, EventFilter, EventStore};
use bomcad_platform_db::TenantDb;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One 2D engineering drawing annotation or revision cloud linked to a tenant file.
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

/// Replays active 2D drawing redline annotations for `file_id`, hydrating human author and
/// resolver names via `resolve_actor(actor_id, fallback_name)`.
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

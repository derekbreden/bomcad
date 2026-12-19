//! External-ERP execution boundary ("beside SAP" / NavWork): deterministic transactional
//! outbox projection over committed `wo.*` and `mes.*` events, ack/nack tracking, and
//! machine-event telemetry queries.

use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, ErpResult, EventFilter, EventStore, PlantId};
use bomcad_ops::WorkOrderId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::oee::MachineEventRecord;

/// Domain event category emitted to an external ERP's transactional outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxEventKind {
    Confirmation,
    Transfer,
    QualityHold,
    Genealogy,
    Downtime,
}

/// Delivery lifecycle state of an external-ERP outbox entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutboxDeliveryStatus {
    #[default]
    Pending,
    Acked,
    Nacked,
}

/// Single deterministic transactional outbox entry projected for an external-ERP work order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalOutboxEntry {
    pub event_id: String,
    pub sequence: u64,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub system: String,
    pub external_order_id: String,
    pub work_order_id: WorkOrderId,
    pub kind: OutboxEventKind,
    pub source_event_type: String,
    pub occurred_at: DateTime<Utc>,
    pub payload: Value,
    pub status: OutboxDeliveryStatus,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acked_by: Option<String>,
}

/// Persisted payload for `mes.outbox_acked` and `mes.outbox_nacked` events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxAckPayload {
    pub event_id: String,
    pub ack: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub recorded_at: DateTime<Utc>,
    pub actor_id: String,
}

/// Persisted payload for `mes.machine_event_recorded` events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineEventRecordedPayload {
    pub record: MachineEventRecord,
}

/// Loads all idempotent edge machine-state telemetry records for `company` in commit order.
pub fn load_machine_events(
    store: &dyn EventStore,
    company: &CompanyCode,
) -> ErpResult<Vec<MachineEventRecord>> {
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("mes".to_string()),
        event_type: Some("mes.machine_event_recorded".to_string()),
        ..Default::default()
    })?;
    let mut seen = BTreeMap::new();
    let mut out = Vec::new();
    for ev in events {
        let Ok(p) = serde_json::from_value::<MachineEventRecordedPayload>(ev.payload) else {
            continue;
        };
        let key = (
            p.record.company.clone(),
            p.record.plant.clone(),
            p.record.event_key.clone(),
        );
        if seen.insert(key, ()).is_none() {
            out.push(p.record);
        }
    }
    Ok(out)
}

fn extract_wo_id_from_payload(payload: &Value) -> Option<WorkOrderId> {
    payload
        .get("work_order_id")
        .and_then(Value::as_str)
        .or_else(|| {
            payload
                .get("key")
                .and_then(|k| k.get("work_order_id"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            payload
                .get("link")
                .and_then(|l| l.get("work_order_id"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            payload
                .get("handoff")
                .and_then(|h| h.get("work_order_id"))
                .and_then(Value::as_str)
        })
        .map(WorkOrderId::new)
}

/// Projects the deterministic transactional outbox directly from committed `wo.*` and `mes.*`
/// events for work orders whose [`bomcad_ops::ExecutionOwnership`] targets an external ERP.
pub fn project_external_outbox(
    store: &dyn EventStore,
    company: &CompanyCode,
    external_orders: &BTreeMap<WorkOrderId, (String, String)>,
) -> ErpResult<Vec<ExternalOutboxEntry>> {
    if external_orders.is_empty() {
        return Ok(Vec::new());
    }
    let all_events = store.query(&EventFilter {
        company: Some(company.clone()),
        ..Default::default()
    })?;

    let mut entries: Vec<ExternalOutboxEntry> = Vec::new();
    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();

    for ev in &all_events {
        let kind = match ev.event_type.as_str() {
            "wo.operation_confirmed" => Some(OutboxEventKind::Confirmation),
            "wo.operation_transferred" => Some(OutboxEventKind::Transfer),
            "mes.qa_failed_ncr_locked" => Some(OutboxEventKind::QualityHold),
            "mes.genealogy_bound" | "mes.as_built_frozen" => Some(OutboxEventKind::Genealogy),
            "mes.operation_paused" => Some(OutboxEventKind::Downtime),
            _ => None,
        };
        let Some(kind) = kind else {
            continue;
        };
        let Some(wo_id) = extract_wo_id_from_payload(&ev.payload) else {
            continue;
        };
        let Some((system, ext_order_id)) = external_orders.get(&wo_id) else {
            continue;
        };
        let plant = ev
            .plant
            .clone()
            .unwrap_or_else(|| PlantId::new("DEFAULT"));
        let event_id = ev.id.to_string();
        let outbox_payload = match kind {
            OutboxEventKind::QualityHold => json!({
                "sap_movement_code": "322",
                "ncr_id": ev.payload.get("ncr_id"),
                "inspection_record_id": ev.payload.get("inspection_record_id"),
                "key": ev.payload.get("key"),
                "quarantine_intent": ev.payload.get("quarantine_intent"),
                "measured_at": ev.payload.get("measured_at"),
            }),
            _ => ev.payload.clone(),
        };
        let idx = entries.len();
        by_id.insert(event_id.clone(), idx);
        entries.push(ExternalOutboxEntry {
            event_id,
            sequence: ev.seq.unwrap_or((idx + 1) as u64),
            company: ev.company.clone(),
            plant,
            system: system.clone(),
            external_order_id: ext_order_id.clone(),
            work_order_id: wo_id,
            kind,
            source_event_type: ev.event_type.clone(),
            occurred_at: ev.occurred_at,
            payload: outbox_payload,
            status: OutboxDeliveryStatus::Pending,
            attempts: 0,
            last_error: None,
            acked_at: None,
            acked_by: None,
        });
    }

    for ev in &all_events {
        if !matches!(ev.event_type.as_str(), "mes.outbox_acked" | "mes.outbox_nacked") {
            continue;
        }
        let Ok(p) = serde_json::from_value::<OutboxAckPayload>(ev.payload.clone()) else {
            continue;
        };
        if let Some(&idx) = by_id.get(&p.event_id) {
            let entry = &mut entries[idx];
            entry.attempts = entry.attempts.saturating_add(1);
            if p.ack {
                entry.status = OutboxDeliveryStatus::Acked;
                entry.acked_at = Some(p.recorded_at);
                entry.acked_by = Some(p.actor_id);
                entry.last_error = None;
            } else {
                entry.status = OutboxDeliveryStatus::Nacked;
                entry.last_error = p.error;
            }
        }
    }

    Ok(entries)
}

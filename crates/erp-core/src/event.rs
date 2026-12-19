use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::calendar::FiscalPeriod;
use crate::error::ErpResult;
use crate::org::{CompanyCode, PlantId};

/// Causally ordered UUIDv7 event identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EventId(pub Uuid);

impl EventId {
    pub fn now() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(u: Uuid) -> Self {
        Self(u)
    }

    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Canonical append-only domain event envelope (`v: 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub id: EventId,
    /// Monotonic sequence assigned by the active store/index on append.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Payload schema version (starts at 1; upgraded deterministically via [`UpcasterRegistry`]).
    #[serde(rename = "v")]
    pub schema_version: u32,
    pub occurred_at: DateTime<Utc>,
    pub recorded_at: DateTime<Utc>,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub actor_id: String,
    /// Writer/session identifier used to shard Git JSONL logs without branch merge conflicts.
    pub writer_id: String,
    /// Aggregate domain (e.g. "stock", "journal", "po", "wo", "so", "eco", "wbs", "invoice", "master").
    pub aggregate_type: String,
    pub aggregate_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<EventId>,
    /// Posted operational corrections always reference the reversed event rather than mutating history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses: Option<EventId>,
    /// Optional commit SHA pinning the Git engineering master snapshot active when posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub event_type: String,
    pub payload: serde_json::Value,
}

impl EventEnvelope {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        company: impl Into<CompanyCode>,
        plant: Option<PlantId>,
        actor_id: impl Into<String>,
        writer_id: impl Into<String>,
        aggregate_type: impl Into<String>,
        aggregate_id: impl Into<String>,
        event_type: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: EventId::now(),
            seq: None,
            schema_version: 1,
            occurred_at: now,
            recorded_at: now,
            company: company.into(),
            plant,
            actor_id: actor_id.into(),
            writer_id: writer_id.into(),
            aggregate_type: aggregate_type.into(),
            aggregate_id: aggregate_id.into(),
            correlation_id: None,
            causation_id: None,
            reverses: None,
            git_commit: None,
            event_type: event_type.into(),
            payload,
        }
    }

    pub fn with_occurred_at(mut self, at: DateTime<Utc>) -> Self {
        self.occurred_at = at;
        self
    }

    pub fn with_git_commit(mut self, sha: impl Into<String>) -> Self {
        self.git_commit = Some(sha.into());
        self
    }

    pub fn with_reverses(mut self, target: EventId) -> Self {
        self.reverses = Some(target);
        self
    }

    pub fn with_correlation(mut self, corr: impl Into<String>) -> Self {
        self.correlation_id = Some(corr.into());
        self
    }

    /// Period folder key `YYYY-MM` used for Git JSONL segment sharding.
    pub fn period_bucket(&self) -> String {
        self.occurred_at.format("%Y-%m").to_string()
    }
}

/// Deterministic event payload upcaster (`from_version -> from_version + 1`).
pub trait EventUpcaster: Send + Sync {
    fn event_type(&self) -> &str;
    fn from_version(&self) -> u32;
    fn upcast(&self, payload: serde_json::Value) -> ErpResult<serde_json::Value>;
}

/// Chained registry that upgrades events through `v1 -> v2 -> ... -> latest` deterministically.
#[derive(Default)]
pub struct UpcasterRegistry {
    upcasters: HashMap<(String, u32), Box<dyn EventUpcaster>>,
}

impl UpcasterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<U: EventUpcaster + 'static>(&mut self, upcaster: U) {
        self.upcasters.insert(
            (upcaster.event_type().to_string(), upcaster.from_version()),
            Box::new(upcaster),
        );
    }

    pub fn upcast(&self, mut event: EventEnvelope) -> ErpResult<EventEnvelope> {
        while let Some(u) = self
            .upcasters
            .get(&(event.event_type.clone(), event.schema_version))
        {
            event.payload = u.upcast(event.payload)?;
            event.schema_version += 1;
        }
        Ok(event)
    }
}

/// Period-close compaction checkpoint allowing historical JSONL segments to be archived cleanly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub company: CompanyCode,
    pub period: FiscalPeriod,
    pub cutoff_event_id: EventId,
    pub cutoff_occurred_at: DateTime<Utc>,
    pub event_count: u64,
    pub state_hash: String,
    pub state_json: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

impl Checkpoint {
    pub fn validate_close(&self, event: &EventEnvelope, previous: u64) -> ErpResult<()> {
        if event.id != self.cutoff_event_id
            || event.company != self.company
            || event.event_type != "period.closed"
            || event.aggregate_id != self.period.key()
            || previous.checked_add(1) != Some(self.event_count)
        {
            return Err(crate::error::ErpError::Validation(
                "The books changed before the month closed.".into(),
            ));
        }
        Ok(())
    }

    pub fn new(
        company: CompanyCode,
        period: FiscalPeriod,
        cutoff_event_id: EventId,
        cutoff_occurred_at: DateTime<Utc>,
        event_count: u64,
        state_json: serde_json::Value,
    ) -> Self {
        let canonical = serde_json::to_vec(&state_json).unwrap_or_default();
        let digest = Sha256::digest(&canonical);
        let state_hash = format!("{:x}", digest);
        Self {
            company,
            period,
            cutoff_event_id,
            cutoff_occurred_at,
            event_count,
            state_hash,
            state_json,
            created_at: Utc::now(),
        }
    }
}

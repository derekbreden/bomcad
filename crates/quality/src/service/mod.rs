//! Tenant-scoped Quality Management application service over [`TenantDb`], [`QualityEngine`],
//! [`MasterStore`], and [`StockLedger`].

pub mod capa;
pub mod certification;
mod eco_link;
pub mod gauges;
pub mod ncr;
pub mod plans_inspections;

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, EventEnvelope, EventFilter, EventStore, JournalEntry,
    PartId, Permission, PlantId, Role, Unit,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, PartValuationConfig, StockBucket, ValuationMethod,
};
use bomcad_master::{
    CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore, PlantRecord,
    WorkOrderStatus, has_master_schema,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    Capa, CapaId, Disposition, GaugeRecord, InspectionPlan, InspectionRecord, InspectionStage,
    InspectionVerdict, Ncr, NcrId, NcrSeverity, QualityEngine,
};

pub use capa::{
    CapaActionInput, CompleteCapaActionBody, CreateCapaBody, ListCapasQuery, PreventiveActionInput,
    UpdateCapa8dBody, VerifyCloseCapaBody, complete_capa_action, list_capas, open_capa,
    spawn_eco_from_capa, update_capa_8d, verify_close_capa,
};
pub use eco_link::{LinkQualityRecord, link_quality_record};
pub use gauges::{
    CreateGaugeBody, QualityCompanyQuery, UpdateGaugeBody, create_gauge, list_gauges, update_gauge,
};
pub use ncr::{
    CreateNcrBody, DispositionNcrBody, ListNcrsQuery, SpawnQualityEcoBody, disposition_ncr,
    list_ncrs, open_ncr, spawn_eco_from_ncr,
};
pub use plans_inspections::{
    CharacteristicInput, CreateInspectionBody, CreatePlanBody, ListInspectionsQuery,
    ListPlansQuery, MeasurementInput, create_plan, list_inspections, list_plans, record_inspection,
};

pub const QUALITY_WRITER_ID: &str = "quality";
pub const EVENT_PLAN_REGISTERED: &str = "qm.plan_registered";
pub const EVENT_GAUGE_META: &str = "qm.gauge_meta";
pub const EVENT_NCR_META: &str = "qm.ncr_meta";
pub const EVENT_CAPA_META: &str = "qm.capa_meta";

/// Typed error returned by Quality Management service operations.
#[derive(Debug, Error)]
pub enum QualityError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{message}")]
    Custom {
        status_code: u16,
        code: &'static str,
        message: String,
        details: Value,
    },
    #[error("{0}")]
    Internal(String),
}

impl From<ErpError> for QualityError {
    fn from(err: ErpError) -> Self {
        match err {
            ErpError::Validation(msg) => {
                if msg.contains("GAUGE_CALIBRATION_EXPIRED") {
                    return Self::Custom {
                        status_code: 422,
                        code: "GAUGE_CALIBRATION_EXPIRED",
                        message: msg,
                        details: Value::Null,
                    };
                }
                if msg.contains("not registered in GaugeRegistry") {
                    return Self::Custom {
                        status_code: 422,
                        code: "GAUGE_NOT_REGISTERED",
                        message: msg,
                        details: Value::Null,
                    };
                }
                Self::Validation(msg)
            }
            ErpError::Unauthorized { .. } => Self::Forbidden(err.to_string()),
            ErpError::NotFound(msg) => Self::NotFound(msg),
            ErpError::ConcurrencyConflict { .. } | ErpError::ClosedPeriod { .. } => {
                Self::Conflict(err.to_string())
            }
            ErpError::CurrencyMismatch { .. }
            | ErpError::InvalidCurrency(_)
            | ErpError::MissingFxRate { .. }
            | ErpError::DimensionMismatch { .. }
            | ErpError::UnknownUnit(_)
            | ErpError::UnbalancedJournal { .. } => Self::Validation(err.to_string()),
            other => Self::Internal(other.to_string()),
        }
    }
}

pub type QualityResult<T> = Result<T, QualityError>;

/// Authenticated caller context passed into Quality service operations.
#[derive(Debug, Clone)]
pub struct QualityCaller {
    pub actor: Actor,
    pub user_id: String,
    pub display_name: String,
    pub is_agent: bool,
}

/// Directory member entry used to resolve human-readable actor names on NCRs and CAPAs.
#[derive(Debug, Clone)]
pub struct QualityMember {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
}

/// Outcome returned by mutating Quality operations containing the JSON response body and
/// tenant live-stream event notifications to publish.
#[derive(Debug, Clone)]
pub struct QualityOutcome {
    pub data: Value,
    pub events: Vec<Value>,
}

/// Evidence linking an Engineering Change Order to quality records in the tenant database.
#[derive(Debug, Clone, Default)]
pub struct QualityEcoArtifactEvidence {
    pub has_linked_ncr: bool,
    pub has_linked_capa: bool,
    pub has_inspection_plan: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct GaugeMetaRecord {
    pub gauge_id: String,
    #[serde(default)]
    pub calibrated_on: Option<NaiveDate>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct NcrMetaRecord {
    pub ncr_id: String,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub linked_eco_id: Option<String>,
    #[serde(default)]
    pub quarantined_in_stock_ledger: bool,
    #[serde(default)]
    pub quarantine_status: Option<String>,
    #[serde(default)]
    pub quarantine_warning: Option<String>,
    #[serde(default)]
    pub quarantined_storage_location: Option<String>,
    #[serde(default)]
    pub quarantined_source_bucket: Option<StockBucket>,
    #[serde(default)]
    pub quarantined_qty: Option<String>,
    #[serde(default)]
    pub quarantined_value: Option<String>,
    #[serde(default)]
    pub gl_journal_entry_id: Option<String>,
    #[serde(default)]
    pub work_order_quality_hold_placed: bool,
    #[serde(default)]
    pub prior_work_order_status: Option<WorkOrderStatus>,
    #[serde(default)]
    pub quarantine_released: bool,
    #[serde(default)]
    pub disposition_movement_event_id: Option<String>,
    #[serde(default)]
    pub disposition_journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CapaMetaRecord {
    pub capa_id: String,
    #[serde(default)]
    pub linked_eco_id: Option<String>,
    #[serde(default)]
    pub action_types: BTreeMap<String, String>,
}

/// Flexible decimal deserialization accepting JSON strings, floats, or integers.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum FlexDecimal {
    Str(String),
    Float(f64),
    Int(i64),
}

impl FlexDecimal {
    pub fn parse(&self, field: &str) -> QualityResult<Decimal> {
        match self {
            Self::Str(s) => s.trim().parse::<Decimal>().map_err(|_| {
                QualityError::Validation(format!("invalid decimal '{}' for '{field}'", s.trim()))
            }),
            Self::Float(f) => {
                if !f.is_finite() {
                    return Err(QualityError::Validation(format!(
                        "non-finite number for '{field}'"
                    )));
                }
                Decimal::try_from(*f)
                    .map_err(|_| QualityError::Validation(format!("invalid decimal for '{field}'")))
            }
            Self::Int(n) => Ok(Decimal::from(*n)),
        }
    }
}

pub(crate) fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> QualityResult<CompanyCode> {
    if let Some(co) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(co));
    }
    if let Ok(Some(first)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|c| c.data.company_code)
            .find(|c| actor.can_access_scope(c, None)))
    }) {
        return Ok(first);
    }
    if let Ok(known) = db.known_companies()
        && let Some(co) = known.into_iter().find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }
    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }
    Ok(CompanyCode::new("US01"))
}

pub(crate) fn enforce_tenant_read(
    caller: &QualityCaller,
    company: &CompanyCode,
) -> QualityResult<()> {
    if !caller.actor.has_permission(Permission::ReadAll) {
        return Err(QualityError::Forbidden("Read permission required".into()));
    }
    if !caller.actor.can_access_scope(company, None) {
        return Err(QualityError::Forbidden(format!(
            "insufficient company scope for '{}'",
            company.as_str()
        )));
    }
    Ok(())
}

pub(crate) fn enforce_quality_write_role(caller: &QualityCaller) -> QualityResult<()> {
    if caller.is_agent {
        return Err(QualityError::Forbidden(
            "agent tokens are read-only on quality write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    if !caller.actor.has_permission(Permission::ManageQuality) {
        return Err(QualityError::Forbidden(
            "Quality, inspection, gauge, MRB, and CAPA actions require Quality management permission"
                .into(),
        ));
    }
    Ok(())
}

pub(crate) fn enforce_capa_verify_close_role(caller: &QualityCaller) -> QualityResult<()> {
    if caller.is_agent {
        return Err(QualityError::Forbidden(
            "Agent tokens cannot verify effectiveness or close a CAPA".into(),
        ));
    }
    let is_qa_or_admin = caller
        .actor
        .roles
        .iter()
        .any(|r| matches!(r, Role::QualityInspector | Role::Admin));
    if !is_qa_or_admin {
        return Err(QualityError::Forbidden(
            "Only a Quality Inspector or Admin can verify effectiveness and close a CAPA".into(),
        ));
    }
    Ok(())
}

pub(crate) fn enforce_quality_or_eng_write(
    caller: &QualityCaller,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> QualityResult<Actor> {
    if caller.is_agent {
        return Err(QualityError::Forbidden(
            "agent tokens are read-only on quality write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    if !caller.actor.can_access_scope(company, plant) {
        return Err(QualityError::Forbidden(format!(
            "insufficient company/plant scope for '{}'",
            company.as_str()
        )));
    }
    if !caller.actor.has_permission(Permission::ManageQuality) {
        return Err(QualityError::Forbidden(
            "Quality, inspection, gauge, MRB, and CAPA actions require Quality management permission"
                .into(),
        ));
    }
    Ok(caller.actor.clone())
}

/// Replays registered inspection plans (`qm.plan_registered`) plus all canonical `QualityEngine`
/// events (`qm.gauge_registered`, `qm.inspection_recorded`, `ncr.*`, `capa.*`) for `company`.
pub fn hydrate_quality_engine(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> QualityResult<QualityEngine> {
    let mut qe = QualityEngine::new(writer_id);
    qe.replay_from_store(db, Some(company))?;
    Ok(qe)
}

pub(crate) fn load_gauge_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> QualityResult<BTreeMap<String, GaugeMetaRecord>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("qm".to_string()),
        event_type: Some(EVENT_GAUGE_META.to_string()),
        ..Default::default()
    })?;
    let mut out = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<GaugeMetaRecord>(ev.payload) {
            out.insert(meta.gauge_id.clone(), meta);
        }
    }
    Ok(out)
}

pub(crate) fn load_ncr_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> QualityResult<BTreeMap<String, NcrMetaRecord>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("ncr".to_string()),
        event_type: Some(EVENT_NCR_META.to_string()),
        ..Default::default()
    })?;
    let mut out: BTreeMap<String, NcrMetaRecord> = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<NcrMetaRecord>(ev.payload) {
            let entry = out
                .entry(meta.ncr_id.clone())
                .or_insert_with(|| NcrMetaRecord {
                    ncr_id: meta.ncr_id.clone(),
                    ..Default::default()
                });
            if meta.work_order_id.is_some() {
                entry.work_order_id = meta.work_order_id;
            }
            if let Some(linked) = meta.linked_eco_id {
                let trimmed = linked.trim();
                entry.linked_eco_id = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            if meta.quarantined_in_stock_ledger {
                entry.quarantined_in_stock_ledger = true;
            }
            if meta.quarantine_status.is_some() {
                entry.quarantine_status = meta.quarantine_status;
            }
            if meta.quarantine_warning.is_some() {
                entry.quarantine_warning = meta.quarantine_warning;
            }
            if meta.quarantined_storage_location.is_some() {
                entry.quarantined_storage_location = meta.quarantined_storage_location;
            }
            if meta.quarantined_source_bucket.is_some() {
                entry.quarantined_source_bucket = meta.quarantined_source_bucket;
            }
            if meta.quarantined_qty.is_some() {
                entry.quarantined_qty = meta.quarantined_qty;
            }
            if meta.quarantined_value.is_some() {
                entry.quarantined_value = meta.quarantined_value;
            }
            if meta.gl_journal_entry_id.is_some() {
                entry.gl_journal_entry_id = meta.gl_journal_entry_id;
            }
            if meta.work_order_quality_hold_placed {
                entry.work_order_quality_hold_placed = true;
            }
            if meta.prior_work_order_status.is_some() {
                entry.prior_work_order_status = meta.prior_work_order_status;
            }
            if meta.quarantine_released {
                entry.quarantine_released = true;
            }
            if meta.disposition_movement_event_id.is_some() {
                entry.disposition_movement_event_id = meta.disposition_movement_event_id;
            }
            if meta.disposition_journal_entry_id.is_some() {
                entry.disposition_journal_entry_id = meta.disposition_journal_entry_id;
            }
        }
    }
    Ok(out)
}

pub(crate) fn load_capa_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> QualityResult<BTreeMap<String, CapaMetaRecord>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("capa".to_string()),
        event_type: Some(EVENT_CAPA_META.to_string()),
        ..Default::default()
    })?;
    let mut out: BTreeMap<String, CapaMetaRecord> = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<CapaMetaRecord>(ev.payload) {
            let entry = out
                .entry(meta.capa_id.clone())
                .or_insert_with(|| CapaMetaRecord {
                    capa_id: meta.capa_id.clone(),
                    linked_eco_id: None,
                    action_types: BTreeMap::new(),
                });
            if let Some(linked) = meta.linked_eco_id {
                entry.linked_eco_id = Some(linked.trim().to_string());
            }
            for (k, v) in meta.action_types {
                entry.action_types.insert(k, v);
            }
        }
    }
    Ok(out)
}

/// Inspects linked NCRs, CAPAs, and inspection plans providing quality artifact evidence for an ECO.
pub fn load_quality_artifact_evidence_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
    part_id: &PartId,
    source_ncr_id: Option<&str>,
    source_capa_id: Option<&str>,
) -> QualityResult<QualityEcoArtifactEvidence> {
    let qe = hydrate_quality_engine(db, company, QUALITY_WRITER_ID)?;
    let ncr_meta = load_ncr_meta(db, company)?;
    let capa_meta = load_capa_meta(db, company)?;

    let has_linked_ncr = source_ncr_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|nid| qe.ncr(&NcrId::new(nid)).is_some())
        || ncr_meta.iter().any(|(nid, meta)| {
            meta.linked_eco_id.as_deref() == Some(eco_id) && qe.ncr(&NcrId::new(nid)).is_some()
        });

    let has_linked_capa = source_capa_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|cid| qe.capa(&CapaId::new(cid)).is_some())
        || qe.capas().values().any(|capa| {
            capa.corrective_actions
                .iter()
                .any(|a| a.linked_eco_id.as_deref() == Some(eco_id))
        })
        || capa_meta.iter().any(|(cid, meta)| {
            meta.linked_eco_id.as_deref() == Some(eco_id) && qe.capa(&CapaId::new(cid)).is_some()
        });

    let has_inspection_plan = qe.plans().values().any(|p| p.part_id == *part_id);

    Ok(QualityEcoArtifactEvidence {
        has_linked_ncr,
        has_linked_capa,
        has_inspection_plan,
    })
}

pub(crate) fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(crate) fn build_member_display_name_map(
    members: &[QualityMember],
    caller: &QualityCaller,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for m in members {
        let dn = m.display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            map.insert(m.user_id.clone(), dn.to_string());
        } else if !m.email.trim().is_empty() {
            map.insert(m.user_id.clone(), m.email.trim().to_string());
        }
    }
    let caller_dn = caller.display_name.trim();
    if !caller_dn.is_empty() && !is_uuid_like_str(caller_dn) {
        map.entry(caller.user_id.clone())
            .or_insert_with(|| caller_dn.to_string());
        map.entry(caller.actor.id.clone())
            .or_insert_with(|| caller_dn.to_string());
    }
    map
}

/// Resolves a human-readable display name for a quality actor identifier, returning `None`
/// for unrecognized raw UUIDs.
pub fn resolve_quality_actor_name(
    member_names: &BTreeMap<String, String>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.get(trimmed) {
        let dn = name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

pub(crate) fn bump_quality_rev(current: &str) -> String {
    let trimmed = current.trim();
    if trimmed.is_empty() {
        return "B".to_string();
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return (n + 1).to_string();
    }
    if trimmed.len() == 1
        && let Some(ch) = trimmed.chars().next()
        && ch.is_ascii_alphabetic()
    {
        let upper = ch.to_ascii_uppercase();
        if upper == 'Z' {
            return "AA".to_string();
        }
        return (((upper as u8) + 1) as char).to_string();
    }
    format!("{trimmed}.1")
}

pub(crate) fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> QualityResult<Vec<T>> {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 500usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(Into::into)
}

pub(crate) fn default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> QualityResult<PlantId> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    let mut plants = list_all_master::<PlantRecord>(db, company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    Ok(plants
        .into_iter()
        .next()
        .map(|p| p.plant_id)
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

pub(crate) fn company_currency(db: &TenantDb, company: &CompanyCode) -> QualityResult<Currency> {
    let rec = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    Ok(rec.map(|c| c.base_currency).unwrap_or(Currency::USD))
}

pub(crate) fn build_quality_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    part_override: Option<(&PartId, Unit, ValuationMethod, InventoryClass)>,
) -> QualityResult<LedgerPolicy> {
    let currency = company_currency(db, company)?;
    let mut policy = LedgerPolicy::new(currency)
        .with_writer(QUALITY_WRITER_ID)
        .with_company_currency(company.clone(), currency);

    let items = list_all_master::<ItemRecord>(db, company)?;
    for item in items {
        let inv_class = match item.kind {
            ItemKind::Manufactured => InventoryClass::FinishedGoods,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory
            | ItemKind::Phantom => InventoryClass::Raw,
        };
        let mut cfg = PartValuationConfig::new(
            item.id,
            item.base_unit,
            ValuationMethod::Fifo,
            inv_class,
            currency,
        );
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }
    if let Some((pid, base_unit, val_method, inv_class)) = part_override {
        let mut cfg =
            PartValuationConfig::new(pid.clone(), base_unit, val_method, inv_class, currency);
        let existing = policy.part_config_for(company, pid);
        cfg.unit_factors = existing.unit_factors;
        policy.register_company_part(company.clone(), cfg);
    }
    Ok(policy)
}

pub(crate) fn append_journal_entry(
    db: &TenantDb,
    actor_id: &str,
    plant: Option<&PlantId>,
    je: &JournalEntry,
) -> QualityResult<()> {
    je.validate_balanced()?;
    let env = EventEnvelope::new(
        je.company.clone(),
        plant.cloned(),
        actor_id,
        QUALITY_WRITER_ID,
        "journal",
        &je.id,
        "journal.posted",
        serde_json::to_value(je)
            .map_err(|e| QualityError::Internal(format!("serializing journal entry: {e}")))?,
    );
    db.append(&[env])?;
    Ok(())
}

pub(crate) fn parse_flexible_date(raw: &str, field: &str) -> QualityResult<NaiveDate> {
    let trimmed = raw.trim();
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Ok(d);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.date_naive());
    }
    if trimmed.len() >= 10
        && let Ok(d) = NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d")
    {
        return Ok(d);
    }
    Err(QualityError::Validation(format!(
        "invalid date '{trimmed}' for '{field}'; expected YYYY-MM-DD or RFC3339 timestamp"
    )))
}

pub(crate) fn parse_inspection_stage(raw: Option<&str>) -> QualityResult<InspectionStage> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(InspectionStage::FinalFat),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "incoming" | "receiving" | "iqc" => Ok(InspectionStage::Incoming),
            "in_process" | "inprocess" | "ipqc" | "first_piece" => Ok(InspectionStage::InProcess),
            "final" | "final_fat" | "fat" | "fai" | "fqc" => Ok(InspectionStage::FinalFat),
            "atex" | "hazardous" => Ok(InspectionStage::Atex),
            other => Err(QualityError::Validation(format!(
                "invalid inspection stage '{other}'; expected incoming, in_process, final_fat, or atex"
            ))),
        },
    }
}

pub(crate) fn parse_ncr_severity(raw: &str) -> QualityResult<NcrSeverity> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "minor" | "low" => Ok(NcrSeverity::Minor),
        "major" | "medium" | "high" => Ok(NcrSeverity::Major),
        "critical" | "safety" => Ok(NcrSeverity::Critical),
        other => Err(QualityError::Validation(format!(
            "invalid NCR severity '{other}'; expected minor, major, or critical"
        ))),
    }
}

pub(crate) fn parse_mrb_disposition(raw: &str) -> QualityResult<Disposition> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "use_as_is" | "use-as-is" | "concession" => Ok(Disposition::UseAsIs),
        "rework" => Ok(Disposition::Rework),
        "scrap" => Ok(Disposition::Scrap),
        "return_to_vendor" | "return-to-vendor" | "rtv" => Ok(Disposition::ReturnToVendor),
        other => Err(QualityError::Validation(format!(
            "invalid MRB disposition '{other}'; expected use_as_is, rework, scrap, or return_to_vendor"
        ))),
    }
}

pub(crate) fn serialize_gauge(g: &GaugeRecord, meta: Option<&GaugeMetaRecord>) -> Value {
    let today = Utc::now().date_naive();
    let calibrated_on = meta
        .and_then(|m| m.calibrated_on)
        .unwrap_or_else(|| g.calibration_due_date - Duration::days(365));
    let status = match meta.and_then(|m| m.status.as_deref()) {
        Some(s) if s.eq_ignore_ascii_case("out_of_service") => "out_of_service".to_string(),
        Some(s) if !s.trim().is_empty() && !g.is_expired_on(today) => s.to_string(),
        _ => {
            if g.is_expired_on(today) {
                "expired".to_string()
            } else {
                "active".to_string()
            }
        }
    };
    json!({
        "gauge_id": g.gauge_id,
        "name": g.name,
        "serial_no": g.serial_no,
        "calibrated_on": calibrated_on.to_string(),
        "calibration_due": g.calibration_due_date.to_string(),
        "calibration_due_date": g.calibration_due_date.to_string(),
        "cert_ref": g.cert_ref,
        "status": status,
        "expired": g.is_expired_on(today),
    })
}

pub(crate) fn serialize_plan(plan: &InspectionPlan) -> Value {
    let chars: Vec<Value> = plan
        .characteristics
        .iter()
        .map(|c| {
            let microns = c.unit == Unit::Mm
                && c.name
                    .to_lowercase()
                    .split(|ch: char| !ch.is_alphabetic())
                    .any(|w| matches!(w, "μm" | "µm" | "um"));
            let limits = c.checked_limits().ok().and_then(|(min, max)| {
                let factor = Decimal::from(if microns { 1000 } else { 1 });
                Some(json!({
                    "minimum": min.checked_mul(factor)?.normalize().to_string(),
                    "maximum": max.checked_mul(factor)?.normalize().to_string(),
                    "unit": if microns { "µm".to_owned() } else { c.unit.to_string() },
                }))
            });
            json!({
                "id": c.id,
                "limits": limits,
                "label": c.name,
                "name": c.name,
                "kind": c.kind,
                "nominal_mm": c.nominal.to_string(),
                "tol_plus_mm": c.upper_tol.to_string(),
                "tol_minus_mm": c.lower_tol.abs().to_string(),
                "nominal": c.nominal.to_string(),
                "lower_tol": c.lower_tol.to_string(),
                "upper_tol": c.upper_tol.to_string(),
                "unit": c.unit,
                "critical": c.critical,
                "measurement_method": c.measurement_method,
                "datum_refs": c.datum_refs,
                "drawing_zone": c.drawing_zone,
            })
        })
        .collect();
    json!({
        "plan_id": plan.id.as_str(),
        "id": plan.id.as_str(),
        "part_id": plan.part_id.as_str(),
        "revision": plan.revision.as_str(),
        "stage": plan.stage,
        "title": plan.title,
        "characteristics": chars,
        "required_digital_checks": plan.required_digital_checks,
        "atex_certificate_ref": plan.atex_certificate_ref,
    })
}

pub(crate) fn serialize_inspection(rec: &InspectionRecord) -> Value {
    let eval_by_key: BTreeMap<(&str, u32), bool> = rec
        .evaluated_results
        .iter()
        .map(|r| ((r.characteristic_id.as_str(), r.sample_no), r.passed))
        .collect();
    let measurements: Vec<Value> = rec
        .measurements
        .iter()
        .map(|m| {
            let passed = eval_by_key
                .get(&(m.characteristic_id.as_str(), m.sample_no))
                .copied();
            json!({
                "characteristic_id": m.characteristic_id,
                "sample_no": m.sample_no,
                "gauge_id": m.gauge_id.as_deref().unwrap_or(""),
                "measured_value": m.measured.value.to_string(),
                "unit": m.measured.unit,
                "passed": passed,
                "is_coupon": m.is_coupon,
                "notes": m.notes,
            })
        })
        .collect();
    json!({
        "inspection_id": rec.id,
        "id": rec.id,
        "company": rec.company.as_str(),
        "plant": rec.plant.as_str(),
        "plan_id": rec.plan_id.as_str(),
        "work_order_id": rec.work_order_id,
        "purchase_order_id": rec.purchase_order_id,
        "part_id": rec.part_id.as_str(),
        "revision": rec.revision.as_str(),
        "stage": rec.stage,
        "lot_id": rec.lot_id,
        "serial_no": rec.serial_no,
        "inspector_id": rec.inspector_id,
        "inspected_at": rec.inspected_at.to_string(),
        "verdict": rec.verdict,
        "passed": rec.verdict == InspectionVerdict::Pass,
        "measurements": measurements,
        "evaluated_results": rec.evaluated_results,
        "digital_checks": rec.digital_checks,
        "failure_reasons": rec.failure_reasons,
    })
}

pub(crate) fn serialize_ncr(
    ncr: &Ncr,
    meta: Option<&NcrMetaRecord>,
    opened_by_name: Option<String>,
) -> Value {
    let work_order_id = meta
        .and_then(|m| m.work_order_id.as_deref())
        .or(ncr.work_order_id.as_deref());
    let quarantined_in_stock_ledger = meta.map(|m| m.quarantined_in_stock_ledger).unwrap_or(false);
    let quarantine_status = meta.and_then(|m| m.quarantine_status.as_deref()).unwrap_or(
        if quarantined_in_stock_ledger {
            "quarantined"
        } else {
            "not_in_stock"
        },
    );
    let quarantined_value = meta
        .and_then(|m| m.quarantined_value.clone())
        .unwrap_or_else(|| {
            if quarantined_in_stock_ledger {
                ncr.total_quarantined_value().amount.to_string()
            } else {
                "0".to_string()
            }
        });
    let quarantined_qty = meta
        .and_then(|m| m.quarantined_qty.clone())
        .unwrap_or_else(|| {
            if quarantined_in_stock_ledger {
                ncr.affected_qty.value.to_string()
            } else {
                "0".to_string()
            }
        });
    json!({
        "ncr_id": ncr.id.as_str(),
        "id": ncr.id.as_str(),
        "company": ncr.company.as_str(),
        "plant": ncr.plant.as_str(),
        "work_order_id": work_order_id,
        "inspection_record_id": ncr.inspection_record_id,
        "part_id": ncr.part_id.as_str(),
        "revision": ncr.revision.as_str(),
        "lot_id": ncr.lot_id,
        "serial_no": ncr.serial_no,
        "affected_qty": ncr.affected_qty,
        "unit_cost": ncr.unit_cost.to_string(),
        "currency": ncr.currency,
        "source_inventory_account": ncr.source_inventory_account,
        "severity": ncr.severity,
        "description": ncr.description,
        "defect_codes": ncr.defect_codes,
        "status": ncr.status,
        "opened_by": ncr.opened_by,
        "opened_by_name": opened_by_name,
        "created_at": ncr.opened_at.to_string(),
        "opened_at": ncr.opened_at.to_string(),
        "disposition": ncr.disposition,
        "capa_id": ncr.capa_id,
        "linked_eco_id": meta.and_then(|m| m.linked_eco_id.as_deref()),
        "quarantined_in_stock_ledger": quarantined_in_stock_ledger,
        "quarantine_status": quarantine_status,
        "quarantine_warning": meta.and_then(|m| m.quarantine_warning.as_deref()),
        "quarantined_qty": quarantined_qty,
        "quarantined_storage_location": meta.and_then(|m| m.quarantined_storage_location.as_deref()),
        "quarantined_value": quarantined_value,
        "quarantine_released": meta.map(|m| m.quarantine_released).unwrap_or(false),
        "gl_journal_entry_id": meta.and_then(|m| m.gl_journal_entry_id.as_deref()),
        "disposition_movement_event_id": meta.and_then(|m| m.disposition_movement_event_id.as_deref()),
        "disposition_journal_entry_id": meta.and_then(|m| m.disposition_journal_entry_id.as_deref()),
        "work_order_quality_hold_placed": meta.map(|m| m.work_order_quality_hold_placed).unwrap_or(false),
    })
}

pub(crate) fn serialize_capa(
    capa: &Capa,
    meta: Option<&CapaMetaRecord>,
    opened_by_name: Option<String>,
) -> Value {
    let first_action = capa.corrective_actions.first();
    let linked_eco_id = match meta.and_then(|m| m.linked_eco_id.as_deref()) {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s),
        None => capa
            .corrective_actions
            .iter()
            .find_map(|a| a.linked_eco_id.as_deref()),
    };
    let actions_json: Vec<Value> = capa
        .corrective_actions
        .iter()
        .map(|a| {
            let action_type = meta
                .and_then(|m| m.action_types.get(&a.action_id))
                .map(String::as_str)
                .unwrap_or("corrective");
            json!({
                "action_id": a.action_id,
                "description": a.description,
                "owner": a.owner,
                "due_date": a.due_date.to_string(),
                "completed_at": a.completed_at.map(|d| d.to_string()),
                "linked_eco_id": a.linked_eco_id,
                "action_type": action_type,
            })
        })
        .collect();
    let preventive_action_items: Vec<Value> = actions_json
        .iter()
        .filter(|v| v["action_type"] == "preventive")
        .cloned()
        .collect();
    json!({
        "capa_id": capa.id.as_str(),
        "id": capa.id.as_str(),
        "company": capa.company.as_str(),
        "plant": capa.plant.as_str(),
        "ncr_id": capa.ncr_ids.first().map(NcrId::as_str),
        "ncr_ids": capa.ncr_ids,
        "root_cause": capa.root_cause,
        "corrective_action": first_action.map(|a| a.description.as_str()).unwrap_or(""),
        "owner": first_action.map(|a| a.owner.as_str()),
        "due_date": first_action.map(|a| a.due_date.to_string()),
        "corrective_actions": actions_json,
        "containment_action": capa.containment_action,
        "preventive_actions": capa.preventive_actions,
        "preventive_action_items": preventive_action_items,
        "status": capa.status,
        "opened_by": capa.opened_by,
        "opened_by_name": opened_by_name,
        "opened_at": capa.opened_at.to_string(),
        "verification": capa.verification,
        "disciplines_8d": capa.disciplines_8d,
        "linked_eco_id": linked_eco_id,
    })
}

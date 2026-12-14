//! Quality Management CRUD routes (`/api/v2/tenants/{tenant}/quality/*`).
//!
//! Exposes authenticated, RBAC-enforced, tenant-scoped CRUD over [`TenantDb`] +
//! [`bomcad_quality::QualityEngine`] for:
//! - Calibrated Metrology Gauges (`GET/POST /quality/gauges`, `PUT /quality/gauges/{id}`)
//! - Inspection Plans (`GET/POST /quality/plans`)
//! - Physical & Attribute Inspections (`GET/POST /quality/inspections` — enforces calibrated-gauge checks)
//! - Non-Conformance Reports (`GET/POST /quality/ncrs` — posts quarantine GL JE when valued)
//! - Corrective & Preventive Actions (`GET/POST /quality/capas`)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post, put};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    JournalEntry, JournalLine, LotId, PartId, Permission, PlantId, Qty, Revision, Role, SerialNo,
    Unit, WbsId, accounts,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_master::{
    CompanyRecord, EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord, ItemKind, ItemRecord,
    ListQuery, MasterEntity, MasterStore, PlantRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb};
use bomcad_quality::{
    AttributeMeasurement, Capa, Capa8dDisciplines, CapaId, Characteristic, CharacteristicKind,
    CorrectiveAction, DigitalCheckEvidence, DigitalCheckKind, Disposition, DispositionDecision,
    EffectivenessVerification, GaugeRecord, InspectionPlan, InspectionPlanId, InspectionRecord,
    InspectionStage, InspectionVerdict, Ncr, NcrId, NcrSeverity, NcrStatus, OpenCapaInput,
    OpenNcrInput, PassFailVerdict, PhysicalMeasurement, QualityEngine, RecordInspectionInput,
};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

const QUALITY_WRITER_ID: &str = "v2-quality";
const EVENT_PLAN_REGISTERED: &str = "qm.plan_registered";
const EVENT_GAUGE_META: &str = "qm.gauge_meta";
const EVENT_NCR_META: &str = "qm.ncr_meta";
const EVENT_CAPA_META: &str = "qm.capa_meta";

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/quality/gauges",
            get(get_quality_gauges).post(post_quality_gauge),
        )
        .route(
            "/tenants/{tenant}/quality/gauges/{id}",
            put(put_quality_gauge),
        )
        .route(
            "/tenants/{tenant}/quality/plans",
            get(get_quality_plans).post(post_quality_plan),
        )
        .route(
            "/tenants/{tenant}/quality/inspections",
            get(get_quality_inspections).post(post_quality_inspection),
        )
        .route(
            "/tenants/{tenant}/quality/ncrs",
            get(get_quality_ncrs).post(post_quality_ncr),
        )
        .route(
            "/tenants/{tenant}/quality/ncrs/{id}/disposition",
            post(post_quality_ncr_disposition),
        )
        .route(
            "/tenants/{tenant}/quality/ncrs/{id}/spawn-eco",
            post(post_quality_ncr_spawn_eco),
        )
        .route(
            "/tenants/{tenant}/quality/capas",
            get(get_quality_capas).post(post_quality_capa),
        )
        .route(
            "/tenants/{tenant}/quality/capas/{id}/actions/{action_id}/complete",
            post(post_quality_capa_complete_action),
        )
        .route(
            "/tenants/{tenant}/quality/capas/{id}/8d",
            patch(patch_quality_capa_8d).put(patch_quality_capa_8d),
        )
        .route(
            "/tenants/{tenant}/quality/capas/{id}/verify-close",
            post(post_quality_capa_verify_close),
        )
        .route(
            "/tenants/{tenant}/quality/capas/{id}/close",
            post(post_quality_capa_verify_close),
        )
        .route(
            "/tenants/{tenant}/quality/capas/{id}/spawn-eco",
            post(post_quality_capa_spawn_eco),
        )
}

// ============================================================================
// Shared Replay & Metadata Hydration (also used by `docs_routes`)
// ============================================================================

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct GaugeMetaRecord {
    gauge_id: String,
    #[serde(default)]
    calibrated_on: Option<NaiveDate>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct NcrMetaRecord {
    ncr_id: String,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    linked_eco_id: Option<String>,
    #[serde(default)]
    quarantined_in_stock_ledger: bool,
    #[serde(default)]
    quarantine_status: Option<String>,
    #[serde(default)]
    quarantine_warning: Option<String>,
    #[serde(default)]
    quarantined_storage_location: Option<String>,
    #[serde(default)]
    quarantined_source_bucket: Option<StockBucket>,
    #[serde(default)]
    quarantined_qty: Option<String>,
    #[serde(default)]
    quarantined_value: Option<String>,
    #[serde(default)]
    gl_journal_entry_id: Option<String>,
    #[serde(default)]
    work_order_quality_hold_placed: bool,
    #[serde(default)]
    prior_work_order_status: Option<WorkOrderStatus>,
    #[serde(default)]
    quarantine_released: bool,
    #[serde(default)]
    disposition_movement_event_id: Option<String>,
    #[serde(default)]
    disposition_journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct CapaMetaRecord {
    capa_id: String,
    #[serde(default)]
    linked_eco_id: Option<String>,
    #[serde(default)]
    action_types: BTreeMap<String, String>,
}

fn enforce_quality_write_role(
    principal: &bomcad_auth::AuthenticatedPrincipal,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    if !principal.actor.has_permission(Permission::ManageQuality) {
        return Err(ApiV2Err::forbidden(
            "Quality, inspection, gauge, MRB, and CAPA actions require Quality management permission",
        ));
    }
    Ok(())
}

fn enforce_capa_verify_close_role(
    principal: &bomcad_auth::AuthenticatedPrincipal,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot verify effectiveness or close a CAPA",
        ));
    }
    let is_qa_or_admin = principal
        .actor
        .roles
        .iter()
        .any(|r| matches!(r, Role::QualityInspector | Role::Admin));
    if !is_qa_or_admin {
        return Err(ApiV2Err::forbidden(
            "Only a Quality Inspector or Admin can verify effectiveness and close a CAPA",
        ));
    }
    Ok(())
}

/// Authorizes Quality (`Permission::ManageQuality`: `QualityInspector`, `Engineer`, `Admin`)
/// human actors within their company/plant scope and returns a scoped [`Actor`] for [`QualityEngine`].
fn enforce_quality_or_eng_write(
    principal: &bomcad_auth::AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<Actor, ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    if !principal.actor.can_access_scope(company, plant) {
        return Err(ApiV2Err::forbidden(format!(
            "insufficient company/plant scope for '{}'",
            company.as_str()
        )));
    }
    if !principal.actor.has_permission(Permission::ManageQuality) {
        return Err(ApiV2Err::forbidden(
            "Quality, inspection, gauge, MRB, and CAPA actions require Quality management permission",
        ));
    }
    Ok(principal.actor.clone())
}

/// Replays registered inspection plans (`qm.plan_registered`) plus all canonical `QualityEngine`
/// events (`qm.gauge_registered`, `qm.inspection_recorded`, `ncr.*`, `capa.*`) for `company`.
pub(crate) fn hydrate_quality_engine(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> Result<QualityEngine, ApiV2Err> {
    let mut qe = QualityEngine::new(writer_id);
    let plan_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("qm".to_string()),
            event_type: Some(EVENT_PLAN_REGISTERED.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in plan_events {
        if let Some(plan_val) = ev.payload.get("plan")
            && let Ok(plan) = serde_json::from_value::<InspectionPlan>(plan_val.clone())
        {
            let _ = qe.register_plan(plan);
        }
    }
    qe.replay_from_store(db, Some(company))
        .map_err(map_erp_err_v2)?;
    Ok(qe)
}

fn load_gauge_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, GaugeMetaRecord>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("qm".to_string()),
            event_type: Some(EVENT_GAUGE_META.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut out = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<GaugeMetaRecord>(ev.payload) {
            out.insert(meta.gauge_id.clone(), meta);
        }
    }
    Ok(out)
}

fn load_ncr_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, NcrMetaRecord>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("ncr".to_string()),
            event_type: Some(EVENT_NCR_META.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut out: BTreeMap<String, NcrMetaRecord> = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<NcrMetaRecord>(ev.payload) {
            let entry = out.entry(meta.ncr_id.clone()).or_insert_with(|| NcrMetaRecord {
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

fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn build_member_display_name_map(state: &V2State, tenant: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(members) = crate::v2::auth_routes::load_tenant_members_view(state, tenant) {
        for m in members {
            let dn = m.display_name.trim();
            if !dn.is_empty() && !is_uuid_like_str(dn) {
                map.insert(m.user_id, dn.to_string());
            } else if !m.email.trim().is_empty() {
                map.insert(m.user_id, m.email.trim().to_string());
            }
        }
    }
    map
}

fn resolve_quality_actor_name(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.and_then(|m| m.get(trimmed)) {
        let dn = name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if let Ok(Some(user)) = state.auth.store().get_user_by_id(trimmed) {
        let dn = user.display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
        let email = user.email.trim();
        if !email.is_empty() {
            return Some(email.to_string());
        }
    }
    if let bomcad_auth::AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = state.auth.mode()
        && trimmed == owner_user_id
    {
        let dn = owner_display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

pub(crate) struct QualityEcoArtifactEvidence {
    pub has_linked_ncr: bool,
    pub has_linked_capa: bool,
    pub has_inspection_plan: bool,
}

pub(crate) fn load_quality_artifact_evidence_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
    part_id: &PartId,
    source_ncr_id: Option<&str>,
    source_capa_id: Option<&str>,
) -> Result<QualityEcoArtifactEvidence, ApiV2Err> {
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

fn load_capa_meta(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, CapaMetaRecord>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("capa".to_string()),
            event_type: Some(EVENT_CAPA_META.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut out: BTreeMap<String, CapaMetaRecord> = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<CapaMetaRecord>(ev.payload) {
            let entry = out.entry(meta.capa_id.clone()).or_insert_with(|| CapaMetaRecord {
                capa_id: meta.capa_id.clone(),
                linked_eco_id: None,
                action_types: BTreeMap::new(),
            });
            if let Some(linked) = meta.linked_eco_id {
                let trimmed = linked.trim();
                entry.linked_eco_id = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            for (k, v) in meta.action_types {
                entry.action_types.insert(k, v);
            }
        }
    }
    Ok(out)
}

fn bump_quality_rev(current: &str) -> String {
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

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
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
    .map_err(map_erp_err_v2)
}

fn default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> Result<PlantId, ApiV2Err> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    let plants = list_all_master::<PlantRecord>(db, company)?;
    Ok(plants
        .into_iter()
        .next()
        .map(|p| p.plant_id)
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

fn company_currency(db: &TenantDb, company: &CompanyCode) -> Result<Currency, ApiV2Err> {
    let rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    Ok(rec.map(|c| c.base_currency).unwrap_or(Currency::USD))
}

fn build_quality_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    part_override: Option<(&PartId, Unit, ValuationMethod, InventoryClass)>,
) -> Result<LedgerPolicy, ApiV2Err> {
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
        let mut cfg = PartValuationConfig::new(pid.clone(), base_unit, val_method, inv_class, currency);
        let existing = policy.part_config_for(company, pid);
        cfg.unit_factors = existing.unit_factors;
        policy.register_company_part(company.clone(), cfg);
    }
    Ok(policy)
}

fn append_journal_entry(
    db: &TenantDb,
    actor_id: &str,
    plant: Option<&PlantId>,
    je: &JournalEntry,
) -> Result<(), ApiV2Err> {
    je.validate_balanced().map_err(map_erp_err_v2)?;
    let env = EventEnvelope::new(
        je.company.clone(),
        plant.cloned(),
        actor_id,
        QUALITY_WRITER_ID,
        "journal",
        &je.id,
        "journal.posted",
        serde_json::to_value(je)
            .map_err(|e| ApiV2Err::internal(format!("serializing journal entry: {e}")))?,
    );
    db.append(&[env]).map_err(map_erp_err_v2)?;
    Ok(())
}

// ============================================================================
// Parsing Helpers (Flexible String/Number Decimals, Dates, Enums)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum FlexDecimal {
    Str(String),
    Float(f64),
    Int(i64),
}

impl FlexDecimal {
    fn parse(&self, field: &str) -> Result<Decimal, ApiV2Err> {
        match self {
            Self::Str(s) => s.trim().parse::<Decimal>().map_err(|_| {
                ApiV2Err::validation(format!("invalid decimal '{}' for '{field}'", s.trim()))
            }),
            Self::Float(f) => {
                if !f.is_finite() {
                    return Err(ApiV2Err::validation(format!(
                        "non-finite number for '{field}'"
                    )));
                }
                Decimal::try_from(*f)
                    .map_err(|_| ApiV2Err::validation(format!("invalid decimal for '{field}'")))
            }
            Self::Int(n) => Ok(Decimal::from(*n)),
        }
    }
}

fn parse_flexible_date(raw: &str, field: &str) -> Result<NaiveDate, ApiV2Err> {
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
    Err(ApiV2Err::validation(format!(
        "invalid date '{trimmed}' for '{field}'; expected YYYY-MM-DD or RFC3339 timestamp"
    )))
}

fn parse_inspection_stage(raw: Option<&str>) -> Result<InspectionStage, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(InspectionStage::FinalFat),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "incoming" | "receiving" | "iqc" => Ok(InspectionStage::Incoming),
            "in_process" | "inprocess" | "ipqc" | "first_piece" => Ok(InspectionStage::InProcess),
            "final" | "final_fat" | "fat" | "fai" | "fqc" => Ok(InspectionStage::FinalFat),
            "atex" | "hazardous" => Ok(InspectionStage::Atex),
            other => Err(ApiV2Err::validation(format!(
                "invalid inspection stage '{other}'; expected incoming, in_process, final_fat, or atex"
            ))),
        },
    }
}

fn parse_ncr_severity(raw: &str) -> Result<NcrSeverity, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "minor" | "low" => Ok(NcrSeverity::Minor),
        "major" | "medium" | "high" => Ok(NcrSeverity::Major),
        "critical" | "safety" => Ok(NcrSeverity::Critical),
        other => Err(ApiV2Err::validation(format!(
            "invalid NCR severity '{other}'; expected minor, major, or critical"
        ))),
    }
}

fn map_quality_err(err: ErpError) -> ApiV2Err {
    if let ErpError::Validation(ref msg) = err {
        if msg.contains("GAUGE_CALIBRATION_EXPIRED") {
            return ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "GAUGE_CALIBRATION_EXPIRED",
                message: msg.clone(),
                details: Value::Null,
            };
        }
        if msg.contains("not registered in GaugeRegistry") {
            return ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "GAUGE_NOT_REGISTERED",
                message: msg.clone(),
                details: Value::Null,
            };
        }
    }
    map_erp_err_v2(err)
}

// ============================================================================
// DTO Serializers (Frontend Contract + Canonical Domain Fields)
// ============================================================================

fn serialize_gauge(g: &GaugeRecord, meta: Option<&GaugeMetaRecord>) -> Value {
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

fn serialize_plan(plan: &InspectionPlan) -> Value {
    let chars: Vec<Value> = plan
        .characteristics
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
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

fn serialize_inspection(rec: &InspectionRecord) -> Value {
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

fn serialize_ncr(
    ncr: &Ncr,
    meta: Option<&NcrMetaRecord>,
    opened_by_name: Option<String>,
) -> Value {
    let work_order_id = meta
        .and_then(|m| m.work_order_id.as_deref())
        .or(ncr.work_order_id.as_deref());
    let quarantined_in_stock_ledger = meta.map(|m| m.quarantined_in_stock_ledger).unwrap_or(false);
    let quarantine_status = meta
        .and_then(|m| m.quarantine_status.as_deref())
        .unwrap_or(if quarantined_in_stock_ledger {
            "quarantined"
        } else {
            "not_in_stock"
        });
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

fn serialize_capa(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    capa: &Capa,
    meta: Option<&CapaMetaRecord>,
) -> Value {
    let opened_by_name = resolve_quality_actor_name(state, member_names, &capa.opened_by);
    let first_action = capa.corrective_actions.first();
    let owner_name =
        first_action.and_then(|a| resolve_quality_actor_name(state, member_names, &a.owner));
    let linked_eco_id = meta
        .and_then(|m| m.linked_eco_id.as_deref())
        .or_else(|| {
            capa.corrective_actions
                .iter()
                .find_map(|a| a.linked_eco_id.as_deref())
        });
    let actions_json: Vec<Value> = capa
        .corrective_actions
        .iter()
        .map(|a| {
            let action_type = meta
                .and_then(|m| m.action_types.get(&a.action_id))
                .map(String::as_str)
                .unwrap_or("corrective");
            let action_owner_name = resolve_quality_actor_name(state, member_names, &a.owner);
            json!({
                "action_id": a.action_id,
                "description": a.description,
                "owner": a.owner,
                "owner_name": action_owner_name,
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
        "owner_name": owner_name,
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

// ============================================================================
// 1. Gauges: GET/POST /quality/gauges, PUT /quality/gauges/{id}
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct QualityCompanyQuery {
    #[serde(default)]
    company: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateGaugeBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    gauge_id: Option<String>,
    name: String,
    serial_no: String,
    #[serde(default)]
    calibrated_on: Option<String>,
    #[serde(alias = "calibration_due_date")]
    calibration_due: String,
    #[serde(default)]
    cert_ref: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateGaugeBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    serial_no: Option<String>,
    #[serde(default)]
    calibrated_on: Option<String>,
    #[serde(default, alias = "calibration_due_date")]
    calibration_due: Option<String>,
    #[serde(default)]
    cert_ref: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

async fn get_quality_gauges(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<QualityCompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let meta = load_gauge_meta(&db, &company)?;
    let gauges: Vec<Value> = qe
        .gauge_registry()
        .all()
        .values()
        .map(|g| serialize_gauge(g, meta.get(&g.gauge_id)))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "gauges": gauges,
    }))
}

async fn post_quality_gauge(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateGaugeBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = default_plant(&db, &company, req.plant.as_deref())?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let gauge_id = match req
        .gauge_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("GAUGE-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("GAUGE-{seq:04}")
        }
    };
    let calibration_due_date = parse_flexible_date(&req.calibration_due, "calibration_due")?;
    let calibrated_on = match req.calibrated_on.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "calibrated_on")?),
        _ => Some(Utc::now().date_naive()),
    };
    let cert_ref = req
        .cert_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "NIST-{}-{}",
                gauge_id,
                calibrated_on.unwrap_or(calibration_due_date)
            )
        });

    let record = GaugeRecord {
        gauge_id: gauge_id.clone(),
        name: req.name.trim().to_string(),
        serial_no: req.serial_no.trim().to_string(),
        calibration_due_date,
        cert_ref,
    };

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    qe.register_gauge(
        db.as_ref(),
        &qe_actor,
        company.clone(),
        plant.clone(),
        record.clone(),
    )
    .map_err(map_quality_err)?;

    let meta = GaugeMetaRecord {
        gauge_id: gauge_id.clone(),
        calibrated_on,
        status: req
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        &gauge_id,
        EVENT_GAUGE_META,
        serde_json::to_value(&meta)
            .map_err(|e| ApiV2Err::internal(format!("serializing gauge meta: {e}")))?,
    );
    db.append(&[meta_env]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "qm.gauge_registered",
            "company": company.as_str(),
            "gauge_id": gauge_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "gauge": serialize_gauge(&record, Some(&meta)),
    }))
}

async fn put_quality_gauge(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, gauge_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: UpdateGaugeBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = default_plant(&db, &company, req.plant.as_deref())?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let existing = qe
        .gauge_registry()
        .get(&gauge_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("gauge '{gauge_id}' not found")))?;
    let prev_meta = load_gauge_meta(&db, &company)?.remove(&gauge_id);

    let calibration_due_date = match req.calibration_due.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "calibration_due")?,
        _ => existing.calibration_due_date,
    };
    let calibrated_on = match req.calibrated_on.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "calibrated_on")?),
        _ => prev_meta.as_ref().and_then(|m| m.calibrated_on),
    };
    let updated = GaugeRecord {
        gauge_id: existing.gauge_id.clone(),
        name: req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.name),
        serial_no: req
            .serial_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.serial_no),
        calibration_due_date,
        cert_ref: req
            .cert_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.cert_ref),
    };

    qe.register_gauge(
        db.as_ref(),
        &qe_actor,
        company.clone(),
        plant.clone(),
        updated.clone(),
    )
    .map_err(map_quality_err)?;

    let meta = GaugeMetaRecord {
        gauge_id: gauge_id.clone(),
        calibrated_on,
        status: req
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| prev_meta.and_then(|m| m.status)),
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        &gauge_id,
        EVENT_GAUGE_META,
        serde_json::to_value(&meta)
            .map_err(|e| ApiV2Err::internal(format!("serializing gauge meta: {e}")))?,
    );
    db.append(&[meta_env]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "qm.gauge_updated",
            "company": company.as_str(),
            "gauge_id": gauge_id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "gauge": serialize_gauge(&updated, Some(&meta)),
    }))
}

// ============================================================================
// 2. Inspection Plans: GET/POST /quality/plans
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListPlansQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CharacteristicInput {
    id: String,
    #[serde(default, alias = "name")]
    label: Option<String>,
    #[serde(default)]
    kind: Option<CharacteristicKind>,
    #[serde(default, alias = "nominal")]
    nominal_mm: Option<FlexDecimal>,
    #[serde(default, alias = "upper_tol")]
    tol_plus_mm: Option<FlexDecimal>,
    #[serde(default)]
    tol_minus_mm: Option<FlexDecimal>,
    #[serde(default)]
    lower_tol: Option<FlexDecimal>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    critical: bool,
    #[serde(default)]
    measurement_method: Option<String>,
    #[serde(default)]
    datum_refs: Vec<String>,
    #[serde(default)]
    drawing_zone: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreatePlanBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    plan_id: Option<String>,
    part_id: String,
    #[serde(default = "default_rev_a")]
    revision: String,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    characteristics: Vec<CharacteristicInput>,
    #[serde(default)]
    required_digital_checks: Vec<DigitalCheckKind>,
    #[serde(default)]
    atex_certificate_ref: Option<String>,
    #[serde(default)]
    import_from_drawing_file_id: Option<String>,
}

fn default_rev_a() -> String {
    "A".to_string()
}

fn parse_first_decimal_token(s: &str) -> Option<Decimal> {
    let mut start: Option<usize> = None;
    let mut end: Option<usize> = None;
    let mut seen_dot = false;
    for (idx, ch) in s.char_indices() {
        if start.is_none() {
            if ch.is_ascii_digit() {
                start = Some(idx);
                end = Some(idx + ch.len_utf8());
            }
        } else if ch.is_ascii_digit() {
            end = Some(idx + ch.len_utf8());
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            end = Some(idx + ch.len_utf8());
        } else {
            break;
        }
    }
    let slice = s.get(start?..end?)?;
    slice.trim_end_matches('.').parse::<Decimal>().ok()
}

fn characteristic_from_drawing_balloon(
    b: &DrawingBalloonRow,
    seen_ids: &mut BTreeSet<String>,
) -> Characteristic {
    let base_id = b
        .characteristic_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("B{}", b.balloon_no));
    let mut ch_id = base_id.clone();
    let mut suffix = 2u32;
    while !seen_ids.insert(ch_id.clone()) {
        ch_id = format!("{base_id}-{suffix}");
        suffix += 1;
    }

    let label = b.label.trim();
    let lower = label.to_ascii_lowercase();
    let kind = if label.contains('Ø')
        || label.contains('ø')
        || lower.contains("dia")
        || lower.contains("bore")
    {
        CharacteristicKind::Diameter
    } else if lower.contains("ra ") || lower.starts_with("ra") || lower.contains("surface finish") {
        CharacteristicKind::SurfaceFinishRa
    } else if lower.contains("thread")
        || lower.contains("unc")
        || lower.contains("unf")
        || lower.contains("go/no-go")
    {
        CharacteristicKind::ThreadPlugGoNoGo
    } else if lower.contains("true position") || lower.contains("tp ") {
        CharacteristicKind::TruePositionGdt
    } else if lower.contains("flatness") {
        CharacteristicKind::FlatnessGdt
    } else if lower.contains("perpendicular") || lower.contains("perp") {
        CharacteristicKind::PerpendicularityGdt
    } else if lower.contains("runout") {
        CharacteristicKind::RunoutGdt
    } else {
        CharacteristicKind::LinearDimension
    };

    let unit = if lower.contains(" in") || lower.ends_with("in") || label.contains('"') {
        Unit::In
    } else {
        Unit::Mm
    };

    let (nominal, upper_tol, lower_tol) = if let Some((lhs, rhs)) = label
        .split_once('±')
        .or_else(|| label.split_once("+/-"))
        .or_else(|| label.split_once("+-"))
    {
        let nom = parse_first_decimal_token(lhs).unwrap_or(Decimal::ZERO);
        let tol = parse_first_decimal_token(rhs)
            .map(|d| d.abs())
            .unwrap_or_else(|| Decimal::new(5, 2));
        (nom, tol, -tol)
    } else {
        let nom = parse_first_decimal_token(label).unwrap_or(Decimal::ZERO);
        let default_tol = if unit == Unit::In {
            Decimal::new(5, 3)
        } else {
            Decimal::new(5, 2)
        };
        (nom, default_tol, -default_tol)
    };

    Characteristic {
        id: ch_id,
        name: if label.is_empty() {
            format!("Balloon #{}", b.balloon_no)
        } else {
            label.to_string()
        },
        kind,
        nominal,
        lower_tol,
        upper_tol,
        unit,
        critical: lower.contains("critical") || lower.contains("ctq") || lower.contains("key"),
        measurement_method: Some("Drawing balloon callout".to_string()),
        datum_refs: Vec::new(),
        drawing_zone: Some(format!(
            "Balloon #{} (P{} @{:.0}%,{:.0}%)",
            b.balloon_no, b.page, b.x_pct, b.y_pct
        )),
    }
}

async fn get_quality_plans(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListPlansQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let plans: Vec<Value> = qe
        .plans()
        .values()
        .filter(|p| part_filter.is_none_or(|pt| p.part_id.as_str() == pt))
        .map(serialize_plan)
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "plans": plans,
    }))
}

async fn post_quality_plan(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreatePlanBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = default_plant(&db, &company, req.plant.as_deref())?;
    let _ = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    let rev_str = if req.revision.trim().is_empty() {
        "A"
    } else {
        req.revision.trim()
    };
    let plan_id_str = match req
        .plan_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("IP-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("IP-{part_id_str}-{rev_str}-{seq:03}")
        }
    };
    let stage = parse_inspection_stage(req.stage.as_deref())?;

    let mut characteristics = Vec::with_capacity(req.characteristics.len());
    let mut seen_char_ids: BTreeSet<String> = BTreeSet::new();
    for c in req.characteristics {
        let ch_id = c.id.trim().to_string();
        if ch_id.is_empty() {
            return Err(ApiV2Err::validation("characteristic id must not be empty"));
        }
        seen_char_ids.insert(ch_id.clone());
        let name = c
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&ch_id)
            .to_string();
        let nominal = match c.nominal_mm {
            Some(v) => v.parse("nominal_mm")?,
            None => Decimal::ZERO,
        };
        let upper_tol = match c.tol_plus_mm {
            Some(v) => v.parse("tol_plus_mm")?.abs(),
            None => Decimal::ZERO,
        };
        let lower_tol = if let Some(lt) = c.lower_tol {
            lt.parse("lower_tol")?
        } else if let Some(tm) = c.tol_minus_mm {
            let v = tm.parse("tol_minus_mm")?;
            if v > Decimal::ZERO { -v } else { v }
        } else {
            -upper_tol
        };
        let unit = match c.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
            None => Unit::Mm,
        };
        characteristics.push(Characteristic {
            id: ch_id,
            name,
            kind: c.kind.unwrap_or_default(),
            nominal,
            lower_tol,
            upper_tol,
            unit,
            critical: c.critical,
            measurement_method: c.measurement_method,
            datum_refs: c.datum_refs,
            drawing_zone: c.drawing_zone,
        });
    }

    // Seed characteristics from persisted 2D drawing balloons when explicitly requested
    // or automatically matched for `part_id` if no characteristics were provided.
    let mut imported_balloon_count: usize = 0;
    let drawing_balloons: Vec<DrawingBalloonRow> = if let Some(fid) = req
        .import_from_drawing_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        db.list_drawing_balloons(&company, fid)
            .map_err(map_erp_err_v2)?
    } else if characteristics.is_empty() {
        let linked_files = db
            .list_tenant_files(&company, Some(part_id_str))
            .map_err(map_erp_err_v2)?;
        let mut collected = Vec::new();
        for f in linked_files {
            let mut file_balloons = db
                .list_drawing_balloons(&company, &f.file_id)
                .map_err(map_erp_err_v2)?;
            collected.append(&mut file_balloons);
        }
        collected
    } else {
        Vec::new()
    };
    for balloon in &drawing_balloons {
        characteristics.push(characteristic_from_drawing_balloon(
            balloon,
            &mut seen_char_ids,
        ));
        imported_balloon_count += 1;
    }

    let plan = InspectionPlan {
        id: InspectionPlanId::new(&plan_id_str),
        part_id: PartId::new(part_id_str),
        revision: Revision::new(rev_str),
        stage,
        title: req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Inspection Plan {} Rev {}", part_id_str, rev_str)),
        characteristics,
        required_digital_checks: req.required_digital_checks,
        atex_certificate_ref: req.atex_certificate_ref,
    };
    plan.validate().map_err(map_quality_err)?;

    let env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        plan.id.as_str(),
        EVENT_PLAN_REGISTERED,
        json!({ "plan": plan }),
    );
    db.append(&[env]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_PLAN_REGISTERED,
            "company": company.as_str(),
            "plan_id": plan.id.as_str(),
            "part_id": plan.part_id.as_str(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "plan": serialize_plan(&plan),
        "imported_balloon_count": imported_balloon_count,
    }))
}

// ============================================================================
// 3. Inspections: GET/POST /quality/inspections
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListInspectionsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MeasurementInput {
    characteristic_id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    sample_no: Option<u32>,
    #[serde(default)]
    gauge_id: Option<String>,
    #[serde(alias = "measured")]
    measured_value: FlexDecimal,
    #[serde(default, alias = "nominal")]
    nominal_mm: Option<FlexDecimal>,
    #[serde(default, alias = "upper_tol")]
    tol_plus_mm: Option<FlexDecimal>,
    #[serde(default)]
    tol_minus_mm: Option<FlexDecimal>,
    #[serde(default)]
    lower_tol: Option<FlexDecimal>,
    #[serde(default)]
    passed: Option<bool>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    is_coupon: bool,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateInspectionBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    inspection_id: Option<String>,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    purchase_order_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    serial_no: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    inspector_id: Option<String>,
    #[serde(default)]
    inspected_at: Option<String>,
    #[serde(default)]
    git_commit: Option<String>,
    #[serde(default)]
    measurements: Vec<MeasurementInput>,
    #[serde(default)]
    attribute_measurements: Vec<AttributeMeasurement>,
    #[serde(default)]
    digital_checks: Vec<DigitalCheckEvidence>,
}

async fn get_quality_inspections(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListInspectionsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let mut records: Vec<&InspectionRecord> = qe
        .inspections()
        .values()
        .filter(|rec| principal.actor.can_access_scope(&rec.company, Some(&rec.plant)))
        .filter(|rec| wo_filter.is_none_or(|wo| rec.work_order_id.as_deref() == Some(wo)))
        .collect();
    records.sort_by(|a, b| b.inspected_at.cmp(&a.inspected_at).then(a.id.cmp(&b.id)));

    let inspections: Vec<Value> = records.into_iter().map(serialize_inspection).collect();
    ok_v2(json!({
        "company": company.as_str(),
        "inspections": inspections,
    }))
}

async fn post_quality_inspection(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateInspectionBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    // Inherit plant, part, and revision from referenced work order if caller omitted them.
    let wo_rec = if let Some(wo_id) = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        db.with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?.map(|s| s.data)))
            .map_err(map_erp_err_v2)?
    } else {
        None
    };
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match wo_rec.as_ref().map(|w| w.plant_id.clone()) {
            Some(p) => p,
            None => default_plant(&db, &company, None)?,
        },
    };
    let mut actor = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let gauge_meta = load_gauge_meta(&db, &company)?;

    let raw_plan_id = req.plan_id.as_deref().map(str::trim).unwrap_or("");
    let is_adhoc_request = raw_plan_id.is_empty()
        || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC")
        || raw_plan_id.to_ascii_uppercase().starts_with("PLAN-ADHOC-");

    let mut attribute_measurements = req.attribute_measurements;
    let mut materialized_plan: Option<InspectionPlan> = None;

    let (plan_id, plan) = if !raw_plan_id.is_empty()
        && let Some(existing) = qe.plan(&InspectionPlanId::new(raw_plan_id)).cloned()
    {
        (existing.id.clone(), existing)
    } else if is_adhoc_request {
        let adhoc_plan_id = if raw_plan_id.is_empty()
            || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC")
        {
            let seq = db
                .next_sequence(&format!("PLAN-ADHOC-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            InspectionPlanId::new(format!("PLAN-ADHOC-{seq:04}"))
        } else {
            InspectionPlanId::new(raw_plan_id)
        };
        let part_id = req
            .part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PartId::new)
            .or_else(|| wo_rec.as_ref().map(|w| w.item_id.clone()))
            .unwrap_or_else(|| PartId::new("PART-ADHOC"));
        let revision = req
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Revision::new)
            .or_else(|| wo_rec.as_ref().map(|w| w.revision.clone()))
            .unwrap_or_else(|| Revision::new("A"));
        let stage = parse_inspection_stage(req.stage.as_deref())?;

        let mut characteristics: Vec<Characteristic> = Vec::new();
        let mut seen_chars: BTreeSet<String> = BTreeSet::new();

        for (idx, m) in req.measurements.iter().enumerate() {
            let ch_id = if m.characteristic_id.trim().is_empty() {
                format!("DIM-{}", idx + 1)
            } else {
                m.characteristic_id.trim().to_string()
            };
            if !seen_chars.insert(ch_id.clone()) {
                continue;
            }
            let unit = match m.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
                None => Unit::Mm,
            };
            let measured_val = m.measured_value.parse("measured_value")?;
            let mut nominal = match m.nominal_mm.as_ref() {
                Some(n) => n.parse("nominal_mm")?,
                None => measured_val,
            };
            let (lower_tol, upper_tol) = if m.tol_plus_mm.is_some()
                || m.tol_minus_mm.is_some()
                || m.lower_tol.is_some()
            {
                let upper = match m.tol_plus_mm.as_ref() {
                    Some(v) => v.parse("tol_plus_mm")?.abs(),
                    None => Decimal::new(1, 1),
                };
                let lower = if let Some(lt) = m.lower_tol.as_ref() {
                    let v = lt.parse("lower_tol")?;
                    if v > Decimal::ZERO { -v } else { v }
                } else if let Some(tm) = m.tol_minus_mm.as_ref() {
                    -tm.parse("tol_minus_mm")?.abs()
                } else {
                    -upper
                };
                (lower, upper)
            } else if m.passed == Some(false) && m.nominal_mm.is_none() {
                // Ad-hoc explicit failure without explicit tolerance band: offset nominal so
                // QualityEngine evaluates this characteristic deterministically as failed.
                nominal = measured_val + Decimal::ONE;
                (Decimal::new(-1, 1), Decimal::new(1, 1))
            } else {
                (Decimal::new(-5, 2), Decimal::new(5, 2))
            };
            let label = m
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| ch_id.clone());
            characteristics.push(Characteristic::bilateral(
                ch_id, label, nominal, lower_tol, upper_tol, unit,
            ));
        }

        for am in &attribute_measurements {
            let ch_id = am.characteristic_id.trim();
            if !ch_id.is_empty() && seen_chars.insert(ch_id.to_string()) {
                characteristics.push(Characteristic::visual_finish(
                    ch_id,
                    ch_id,
                    "Ad-hoc attribute check",
                ));
            }
        }

        if characteristics.is_empty() {
            characteristics.push(Characteristic::visual_finish(
                "VISUAL-1",
                "Ad-Hoc Visual & Dimensional Verification",
                "Ad-hoc inspection sign-off",
            ));
            attribute_measurements.push(AttributeMeasurement {
                characteristic_id: "VISUAL-1".to_string(),
                sample_no: 1,
                verdict: PassFailVerdict {
                    passed: true,
                    gauge_used: "VISUAL".to_string(),
                    note: "Ad-hoc inspection sign-off".to_string(),
                },
                gauge_id: None,
            });
        }

        let adhoc_plan = InspectionPlan {
            id: adhoc_plan_id.clone(),
            part_id: part_id.clone(),
            revision,
            stage,
            title: format!("Ad-Hoc Inspection Plan ({})", part_id.as_str()),
            characteristics,
            required_digital_checks: Vec::new(),
            atex_certificate_ref: None,
        };
        adhoc_plan.validate().map_err(map_quality_err)?;
        qe.register_plan(adhoc_plan.clone())
            .map_err(map_quality_err)?;

        let plan_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "qm",
            adhoc_plan.id.as_str(),
            EVENT_PLAN_REGISTERED,
            json!({ "plan": adhoc_plan }),
        );
        db.append(&[plan_env]).map_err(map_erp_err_v2)?;
        materialized_plan = Some(adhoc_plan.clone());
        (adhoc_plan_id, adhoc_plan)
    } else {
        return Err(ApiV2Err::not_found(format!(
            "Inspection plan '{}' not found",
            raw_plan_id
        )));
    };

    let was_adhoc_materialized = materialized_plan.is_some();

    if let Some(req_part) = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && req_part != plan.part_id.as_str()
    {
        return Err(ApiV2Err::validation(format!(
            "part_id '{req_part}' does not match inspection plan '{}' part '{}'",
            plan.id, plan.part_id
        )));
    }

    let inspected_at = match req.inspected_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "inspected_at")?,
        _ => Utc::now().date_naive(),
    };

    // Enforce calibrated-gauge check strictly against `GaugeRegistry` whenever any gauge_id is
    // provided OR gauges are registered in the tenant (for formal plans).
    let mut measurements = Vec::with_capacity(req.measurements.len());
    let mut sample_counters: BTreeMap<String, u32> = BTreeMap::new();
    let mut any_gauge_referenced = false;

    for (idx, m) in req.measurements.into_iter().enumerate() {
        let ch_id = if m.characteristic_id.trim().is_empty() && was_adhoc_materialized {
            format!("DIM-{}", idx + 1)
        } else {
            m.characteristic_id.trim().to_string()
        };
        if ch_id.is_empty() {
            return Err(ApiV2Err::validation(
                "measurement characteristic_id must not be empty",
            ));
        }
        let default_unit = plan
            .characteristic(&ch_id)
            .map(|c| c.unit)
            .unwrap_or(Unit::Mm);
        let unit = match m.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
            None => default_unit,
        };
        let val = m.measured_value.parse("measured_value")?;
        let counter = sample_counters.entry(ch_id.clone()).or_insert(0);
        *counter += 1;
        let sample_no = m.sample_no.unwrap_or(*counter);
        let gauge_id = m
            .gauge_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        if let Some(ref gid) = gauge_id {
            any_gauge_referenced = true;
            if gauge_meta
                .get(gid)
                .and_then(|gm| gm.status.as_deref())
                .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
            {
                return Err(ApiV2Err {
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    code: "GAUGE_OUT_OF_SERVICE",
                    message: format!("gauge '{gid}' is marked out_of_service and cannot record measurements"),
                    details: json!({ "gauge_id": gid }),
                });
            }
        }

        measurements.push(PhysicalMeasurement {
            characteristic_id: ch_id,
            sample_no,
            measured: Qty::new(val, unit),
            is_coupon: m.is_coupon,
            gauge_id,
            notes: m.notes,
        });
    }

    for am in &attribute_measurements {
        if let Some(gid) = am.gauge_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            any_gauge_referenced = true;
            if gauge_meta
                .get(gid)
                .and_then(|gm| gm.status.as_deref())
                .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
            {
                return Err(ApiV2Err {
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    code: "GAUGE_OUT_OF_SERVICE",
                    message: format!("gauge '{gid}' is marked out_of_service and cannot record measurements"),
                    details: json!({ "gauge_id": gid }),
                });
            }
        }
    }

    // Strict fail-closed gauge enforcement whenever gauges are referenced, or whenever gauges are
    // registered in the tenant for formal inspection plans.
    if any_gauge_referenced || (!was_adhoc_materialized && !qe.gauge_registry().is_empty()) {
        qe.set_require_registered_gauges(true);
    }

    let inspection_id = match req
        .inspection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("INSP-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("INSP-{}-{seq:04}", inspected_at.format("%Y"))
        }
    };

    if let Some(insp) = req
        .inspector_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Preserve actor RBAC roles & scope while stamping inspector_id if requested.
        actor.id = insp.to_string();
    }

    let input = RecordInspectionInput {
        id: inspection_id,
        company: company.clone(),
        plant: plant.clone(),
        plan_id,
        lot_id: req
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new),
        serial_no: req
            .serial_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SerialNo::new),
        work_order_id: req
            .work_order_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        purchase_order_id: req
            .purchase_order_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        wbs_id: req
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new),
        inspected_at,
        git_commit: req.git_commit,
        digital_checks: req.digital_checks,
        measurements,
    };

    let out = qe
        .record_inspection_with_attributes(db.as_ref(), &actor, input, attribute_measurements)
        .map_err(map_quality_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "qm.inspection_recorded",
            "company": company.as_str(),
            "inspection_id": out.record.id,
            "work_order_id": out.record.work_order_id,
            "verdict": out.record.verdict,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "inspection": serialize_inspection(&out.record),
        "materialized_plan": materialized_plan.as_ref().map(serialize_plan),
    }))
}

// ============================================================================
// 4. NCRs: GET/POST /quality/ncrs
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListNcrsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateNcrBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    ncr_id: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    inspection_record_id: Option<String>,
    part_id: String,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    serial_no: Option<String>,
    #[serde(default)]
    affected_qty: Option<FlexDecimal>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    unit_cost: Option<FlexDecimal>,
    #[serde(default)]
    source_inventory_account: Option<String>,
    severity: String,
    description: String,
    #[serde(default)]
    defect_codes: Vec<String>,
    #[serde(default)]
    defect_code: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default)]
    opened_at: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
}

async fn get_quality_ncrs(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListNcrsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let meta = load_ncr_meta(&db, &company)?;
    let mut list: Vec<&Ncr> = qe
        .ncrs()
        .values()
        .filter(|n| principal.actor.can_access_scope(&n.company, Some(&n.plant)))
        .filter(|n| {
            wo_filter.is_none_or(|wo| {
                meta.get(n.id.as_str())
                    .and_then(|m| m.work_order_id.as_deref())
                    .or(n.work_order_id.as_deref())
                    == Some(wo)
            })
        })
        .collect();
    list.sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then(a.id.cmp(&b.id)));

    let member_names = build_member_display_name_map(&state, &tenant);
    let ncrs: Vec<Value> = list
        .into_iter()
        .map(|n| {
            let opened_by_name =
                resolve_quality_actor_name(&state, Some(&member_names), &n.opened_by);
            serialize_ncr(n, meta.get(n.id.as_str()), opened_by_name)
        })
        .collect();
    ok_v2(json!({
        "company": company.as_str(),
        "ncrs": ncrs,
    }))
}

async fn post_quality_ncr(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: CreateNcrBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;

    let resolved_work_order_id: Option<String> = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            req.inspection_record_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|insp_id| qe.inspection(insp_id))
                .and_then(|rec| rec.work_order_id.clone())
        });

    let wo_rec = if let Some(ref wo_id) = resolved_work_order_id {
        db.with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?.map(|s| s.data)))
            .map_err(map_erp_err_v2)?
            .filter(|w| w.company == company)
    } else {
        None
    };
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match wo_rec.as_ref() {
            Some(wo) => wo.plant_id.clone(),
            None => default_plant(&db, &company, None)?,
        },
    };
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    let item_rec = db
        .with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, part_id_str)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?
        .filter(|i| i.company == company);

    let severity = parse_ncr_severity(&req.severity)?;
    let opened_at = match req.opened_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "opened_at")?,
        _ => Utc::now().date_naive(),
    };
    let ncr_id = match req
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => NcrId::new(id),
        None => {
            let seq = db
                .next_sequence(&format!("NCR-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            NcrId::new(format!("NCR-{}-{seq:04}", opened_at.format("%Y")))
        }
    };
    let revision = req
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .or_else(|| wo_rec.as_ref().map(|w| w.revision.clone()))
        .or_else(|| item_rec.as_ref().and_then(|i| i.revision.clone()))
        .unwrap_or_else(|| Revision::new("A"));
    let qty_val = match req.affected_qty {
        Some(v) => v.parse("affected_qty")?,
        None => Decimal::ONE,
    };
    let unit = match req.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
        None => item_rec.as_ref().map(|i| i.base_unit).unwrap_or(Unit::Ea),
    };
    let unit_cost = match req.unit_cost {
        Some(v) => v.parse("unit_cost")?,
        None => item_rec
            .as_ref()
            .map(|i| i.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO)
            .unwrap_or(Decimal::ZERO),
    };
    let currency = company_currency(&db, &company)?;
    let source_inventory_account = req
        .source_inventory_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if resolved_work_order_id.is_some() {
                accounts::INVENTORY_WIP.to_string()
            } else if let Some(ref item) = item_rec {
                if let Some(ref acct) = item.inventory_account {
                    acct.as_str().to_string()
                } else if item.kind == ItemKind::Manufactured {
                    accounts::INVENTORY_FG.to_string()
                } else {
                    accounts::INVENTORY_RAW.to_string()
                }
            } else {
                accounts::INVENTORY_WIP.to_string()
            }
        });

    let mut defect_codes: Vec<String> = req
        .defect_codes
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(dc) = req
        .defect_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !defect_codes.iter().any(|existing| existing == dc)
    {
        defect_codes.push(dc.to_string());
    }

    let out = qe
        .open_ncr(
            db.as_ref(),
            &qe_actor,
            OpenNcrInput {
                id: ncr_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                inspection_record_id: req.inspection_record_id,
                part_id: PartId::new(part_id_str),
                revision,
                lot_id: req
                    .lot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(LotId::new),
                serial_no: req
                    .serial_no
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(SerialNo::new),
                affected_qty: Qty::new(qty_val, unit),
                unit_cost,
                currency,
                source_inventory_account,
                severity,
                description: req.description.trim().to_string(),
                defect_codes,
                opened_at,
                wbs_id: req
                    .wbs_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(WbsId::new)
                    .or_else(|| wo_rec.as_ref().and_then(|w| w.wbs_id.clone())),
            },
        )
        .map_err(map_quality_err)?;

    // Physically quarantine matching unrestricted/Q-stock in StockLedger via SAP 322 (`stock.quarantined`)
    // so quarantined units cannot be picked or shipped. GL 1340 posts only when StockLedger moves stock.
    let mut quarantined_in_stock_ledger = false;
    let mut posted_journal_entry: Option<JournalEntry> = None;
    let mut quarantined_value = Decimal::ZERO;
    let mut quarantined_qty = Decimal::ZERO;
    let mut quarantined_storage_location: Option<String> = None;
    let mut quarantined_source_bucket: Option<StockBucket> = None;
    let mut quarantine_failure_reason: Option<String> = None;

    if let Ok(stock_ledger) = StockLedger::project(db.as_ref(), &company) {
        let requested_sloc = req
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matched_pos = stock_ledger
            .positions()
            .filter(|p| {
                p.key.company == company
                    && p.key.plant == plant
                    && p.key.part_id == out.ncr.part_id
                    && p.key.bucket.can_issue_or_deliver()
                    && requested_sloc.is_none_or(|sl| p.key.storage_location.as_str() == sl)
                    && match out.ncr.lot_id.as_ref() {
                        Some(lot) => p.key.lot_id.as_ref() == Some(lot),
                        None => true,
                    }
                    && match out.ncr.serial_no.as_ref() {
                        Some(sn) => p.key.serial_no.as_ref() == Some(sn),
                        None => p.key.serial_no.is_none(),
                    }
                    && p.available() >= qty_val
            })
            .min_by_key(|p| {
                let bucket_rank = if matches!(p.key.bucket, StockBucket::Unrestricted) {
                    0u8
                } else {
                    1u8
                };
                let lot_rank = if out.ncr.lot_id.is_none() && p.key.lot_id.is_none() {
                    0u8
                } else {
                    1u8
                };
                (bucket_rank, lot_rank, p.key.storage_location.as_str().to_string())
            })
            .cloned();

        if let Some(pos) = matched_pos {
            let policy = build_quality_ledger_policy(
                &db,
                &company,
                Some((
                    &out.ncr.part_id,
                    pos.base_unit,
                    pos.valuation_method,
                    pos.inventory_class,
                )),
            )?;
            let mut mvt = MovementRequest::move_to_quarantine(
                company.clone(),
                plant.clone(),
                pos.key.storage_location.clone(),
                out.ncr.part_id.clone(),
                Qty::new(qty_val, unit),
                opened_at,
                out.ncr.id.as_str(),
            );
            mvt.bucket = pos.key.bucket.clone();
            mvt.lot_id = pos.key.lot_id.clone();
            mvt.serial_no = pos.key.serial_no.clone();
            mvt.wbs_id = out.ncr.wbs_id.clone();
            mvt.order_id = resolved_work_order_id.clone();
            mvt.reason = Some(format!(
                "NCR {} physical quarantine: {}",
                out.ncr.id.as_str(),
                out.ncr.description
            ));
            let sys_actor = Actor::system_admin(principal.actor.id.clone());
            match LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, mvt) {
                Ok(mvt_res) => {
                    quarantined_in_stock_ledger = true;
                    quarantined_qty = qty_val;
                    quarantined_value = mvt_res.total_value.amount;
                    quarantined_storage_location =
                        Some(pos.key.storage_location.as_str().to_string());
                    quarantined_source_bucket = Some(pos.key.bucket.clone());
                    posted_journal_entry = mvt_res.journal_entry;
                }
                Err(err) => {
                    quarantine_failure_reason = Some(err.to_string());
                }
            }
        }
    }

    let (quarantine_status, quarantine_warning) = if quarantined_in_stock_ledger {
        ("quarantined".to_string(), None)
    } else {
        let lot_clause = out
            .ncr
            .lot_id
            .as_ref()
            .map(|l| format!(" (lot '{}')", l.as_str()))
            .unwrap_or_default();
        let detail = quarantine_failure_reason
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        (
            "not_in_stock".to_string(),
            Some(format!(
                "No unrestricted shelf stock of '{}'{lot_clause} was available for {} {}; no physical quarantine transfer or GL 1340 entry was posted{detail}.",
                out.ncr.part_id.as_str(),
                qty_val,
                unit,
            )),
        )
    };

    // Place linked open WorkOrder on Quality Hold (`WorkOrderStatus::OnHold`) and emit audit event.
    let mut wo_quality_hold_placed = false;
    let mut prior_work_order_status: Option<WorkOrderStatus> = None;
    if let Some(ref wo_id) = resolved_work_order_id {
        let (placed, held_plant, prev_status) = db
            .with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                    && stored.data.company == company
                    && !matches!(
                        stored.data.status,
                        WorkOrderStatus::Completed
                            | WorkOrderStatus::Closed
                            | WorkOrderStatus::Cancelled
                    )
                {
                    let prev = stored.data.status;
                    let captured_prev = (prev != WorkOrderStatus::OnHold).then_some(prev);
                    if prev != WorkOrderStatus::OnHold {
                        stored.data.status = WorkOrderStatus::OnHold;
                        let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                    }
                    return Ok((true, Some(stored.data.plant_id.clone()), captured_prev));
                }
                Ok((false, None, None))
            })
            .map_err(map_erp_err_v2)?;

        if placed {
            wo_quality_hold_placed = true;
            prior_work_order_status = prev_status;
            let hold_env = EventEnvelope::new(
                company.clone(),
                held_plant.or_else(|| Some(plant.clone())),
                &principal.actor.id,
                QUALITY_WRITER_ID,
                "wo",
                wo_id,
                "wo.quality_hold_placed",
                json!({
                    "work_order_id": wo_id,
                    "ncr_id": out.ncr.id.as_str(),
                    "part_id": out.ncr.part_id.as_str(),
                    "severity": out.ncr.severity,
                    "reason": out.ncr.description,
                    "quality_hold": true,
                    "prior_status": prior_work_order_status,
                    "placed_by": principal.actor.id,
                    "placed_at": opened_at.to_string(),
                }),
            );
            db.append(&[hold_env]).map_err(map_erp_err_v2)?;
            state.publish_tenant_event(
                &tenant,
                json!({
                    "kind": "wo.quality_hold_placed",
                    "company": company.as_str(),
                    "work_order_id": wo_id,
                    "ncr_id": out.ncr.id.as_str(),
                    "actor": principal.actor.id,
                }),
            );
        }
    }

    let gl_journal_entry_id = posted_journal_entry.as_ref().map(|j| j.id.clone());
    let meta = NcrMetaRecord {
        ncr_id: ncr_id.as_str().to_string(),
        work_order_id: resolved_work_order_id,
        linked_eco_id: None,
        quarantined_in_stock_ledger,
        quarantine_status: Some(quarantine_status.clone()),
        quarantine_warning: quarantine_warning.clone(),
        quarantined_storage_location,
        quarantined_source_bucket,
        quarantined_qty: Some(quarantined_qty.to_string()),
        quarantined_value: Some(quarantined_value.to_string()),
        gl_journal_entry_id: gl_journal_entry_id.clone(),
        work_order_quality_hold_placed: wo_quality_hold_placed,
        prior_work_order_status,
        quarantine_released: false,
        disposition_movement_event_id: None,
        disposition_journal_entry_id: None,
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        QUALITY_WRITER_ID,
        "ncr",
        ncr_id.as_str(),
        EVENT_NCR_META,
        serde_json::to_value(&meta)
            .map_err(|e| ApiV2Err::internal(format!("serializing NCR meta: {e}")))?,
    );
    db.append(&[meta_env]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "ncr.opened",
            "company": company.as_str(),
            "ncr_id": out.ncr.id.as_str(),
            "part_id": out.ncr.part_id.as_str(),
            "severity": out.ncr.severity,
            "quarantined_in_stock_ledger": quarantined_in_stock_ledger,
            "quarantine_status": quarantine_status,
            "work_order_quality_hold_placed": wo_quality_hold_placed,
            "actor": principal.actor.id,
        }),
    );

    let opened_by_name = resolve_quality_actor_name(&state, None, &out.ncr.opened_by);
    created_v2(json!({
        "ncr": serialize_ncr(&out.ncr, Some(&meta), opened_by_name),
        "journal_entry": posted_journal_entry,
        "quarantined_in_stock_ledger": quarantined_in_stock_ledger,
        "quarantine_status": quarantine_status,
        "quarantine_warning": quarantine_warning,
        "quarantined_qty": quarantined_qty.to_string(),
        "quarantined_value": quarantined_value.to_string(),
        "gl_journal_entry_id": gl_journal_entry_id,
        "work_order_quality_hold_placed": wo_quality_hold_placed,
    }))
}

// ============================================================================
// 5. CAPAs: GET/POST /quality/capas
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListCapasQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    ncr_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CapaActionInput {
    #[serde(default)]
    action_id: Option<String>,
    description: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default, alias = "eco_id")]
    linked_eco_id: Option<String>,
    #[serde(default, alias = "type")]
    action_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PreventiveActionInput {
    Text(String),
    Structured(CapaActionInput),
}

fn normalize_capa_action_type(raw: Option<&str>, default_type: &'static str) -> String {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "preventive" | "pa" | "preventative" => "preventive".to_string(),
        "corrective" | "ca" => "corrective".to_string(),
        "" => default_type.to_string(),
        _ => default_type.to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct CreateCapaBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    capa_id: Option<String>,
    #[serde(default)]
    ncr_id: Option<String>,
    #[serde(default)]
    ncr_ids: Vec<String>,
    root_cause: String,
    #[serde(default)]
    corrective_action: Option<String>,
    #[serde(default)]
    corrective_actions: Vec<CapaActionInput>,
    #[serde(default)]
    containment_action: Option<String>,
    #[serde(default)]
    preventive_actions: Vec<PreventiveActionInput>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    opened_at: Option<String>,
    #[serde(default, alias = "eco_id")]
    linked_eco_id: Option<String>,
    #[serde(default)]
    disciplines_8d: Option<Capa8dDisciplines>,
}

async fn get_quality_capas(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListCapasQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ncr_filter = query
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let capa_meta = load_capa_meta(&db, &company)?;
    let mut list: Vec<&Capa> = qe
        .capas()
        .values()
        .filter(|c| principal.actor.can_access_scope(&c.company, Some(&c.plant)))
        .filter(|c| ncr_filter.is_none_or(|nid| c.ncr_ids.iter().any(|x| x.as_str() == nid)))
        .collect();
    list.sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then(a.id.cmp(&b.id)));

    let member_names = build_member_display_name_map(&state, &tenant);
    let capas: Vec<Value> = list
        .into_iter()
        .map(|c| serialize_capa(&state, Some(&member_names), c, capa_meta.get(c.id.as_str())))
        .collect();
    ok_v2(json!({
        "company": company.as_str(),
        "capas": capas,
    }))
}

async fn post_quality_capa(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: CreateCapaBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;

    let mut ncr_ids: Vec<NcrId> = req
        .ncr_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(NcrId::new)
        .collect();
    if let Some(single) = req
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let nid = NcrId::new(single);
        if !ncr_ids.contains(&nid) {
            ncr_ids.push(nid);
        }
    }

    // Inherit plant from the first linked NCR when caller omits `plant`.
    let ncr_plant = ncr_ids
        .first()
        .and_then(|nid| qe.ncr(nid))
        .map(|n| n.plant.clone());
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match ncr_plant {
            Some(p) => p,
            None => default_plant(&db, &company, None)?,
        },
    };
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&plant))?;

    let opened_at = match req.opened_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "opened_at")?,
        _ => Utc::now().date_naive(),
    };
    let capa_id = match req
        .capa_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => CapaId::new(id),
        None => {
            let seq = db
                .next_sequence(&format!("CAPA-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            CapaId::new(format!("CAPA-{}-{seq:04}", opened_at.format("%Y")))
        }
    };

    let default_owner = req
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&principal.actor.id)
        .to_string();
    let default_due_date = match req.due_date.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
        _ => opened_at + Duration::days(14),
    };

    let mut actions: Vec<CorrectiveAction> = Vec::new();
    let mut preventive_strings: Vec<String> = Vec::new();
    let mut action_types: BTreeMap<String, String> = BTreeMap::new();
    let mut ca_seq = 0usize;
    let mut pa_seq = 0usize;

    for raw in req.corrective_actions {
        let desc = raw.description.trim();
        if desc.is_empty() {
            continue;
        }
        let kind = normalize_capa_action_type(raw.action_type.as_deref(), "corrective");
        let action_id = match raw
            .action_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => id.to_string(),
            None if kind == "preventive" => {
                pa_seq += 1;
                format!("PA-{pa_seq}")
            }
            None => {
                ca_seq += 1;
                format!("CA-{ca_seq}")
            }
        };
        let due_date = match raw.due_date.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
            _ => default_due_date,
        };
        let completed_at = match raw.completed_at.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "completed_at")?),
            _ => None,
        };
        let owner = raw
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| default_owner.clone());
        let linked_eco = raw
            .linked_eco_id
            .as_deref()
            .or(req.linked_eco_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if kind == "preventive" && !preventive_strings.iter().any(|s| s == desc) {
            preventive_strings.push(desc.to_string());
        }
        action_types.insert(action_id.clone(), kind);
        actions.push(CorrectiveAction {
            action_id,
            description: desc.to_string(),
            owner,
            due_date,
            completed_at,
            linked_eco_id: linked_eco,
        });
    }

    for pa in req.preventive_actions {
        match pa {
            PreventiveActionInput::Text(txt) => {
                let trimmed = txt.trim();
                if !trimmed.is_empty() && !preventive_strings.iter().any(|s| s == trimmed) {
                    preventive_strings.push(trimmed.to_string());
                }
            }
            PreventiveActionInput::Structured(raw) => {
                let desc = raw.description.trim();
                if desc.is_empty() {
                    continue;
                }
                let kind = normalize_capa_action_type(raw.action_type.as_deref(), "preventive");
                let action_id = match raw
                    .action_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(id) => id.to_string(),
                    None => {
                        pa_seq += 1;
                        format!("PA-{pa_seq}")
                    }
                };
                let due_date = match raw.due_date.as_deref().map(str::trim) {
                    Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
                    _ => default_due_date,
                };
                let completed_at = match raw.completed_at.as_deref().map(str::trim) {
                    Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "completed_at")?),
                    _ => None,
                };
                let owner = raw
                    .owner
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| default_owner.clone());
                let linked_eco = raw
                    .linked_eco_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if !preventive_strings.iter().any(|s| s == desc) {
                    preventive_strings.push(desc.to_string());
                }
                action_types.insert(action_id.clone(), kind);
                actions.push(CorrectiveAction {
                    action_id,
                    description: desc.to_string(),
                    owner,
                    due_date,
                    completed_at,
                    linked_eco_id: linked_eco,
                });
            }
        }
    }

    if actions.is_empty()
        && let Some(desc) = req
            .corrective_action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        action_types.insert("CA-1".to_string(), "corrective".to_string());
        actions.push(CorrectiveAction {
            action_id: "CA-1".to_string(),
            description: desc.to_string(),
            owner: default_owner.clone(),
            due_date: default_due_date,
            completed_at: None,
            linked_eco_id: req
                .linked_eco_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
    } else if actions.is_empty() && !preventive_strings.is_empty() {
        for desc in &preventive_strings {
            pa_seq += 1;
            let action_id = format!("PA-{pa_seq}");
            action_types.insert(action_id.clone(), "preventive".to_string());
            actions.push(CorrectiveAction {
                action_id,
                description: desc.clone(),
                owner: default_owner.clone(),
                due_date: default_due_date,
                completed_at: None,
                linked_eco_id: None,
            });
        }
    }

    let mut capa_record = qe
        .open_capa(
            db.as_ref(),
            &qe_actor,
            OpenCapaInput {
                id: capa_id,
                company: company.clone(),
                plant: plant.clone(),
                ncr_ids,
                root_cause: req.root_cause.trim().to_string(),
                containment_action: req.containment_action,
                corrective_actions: actions,
                preventive_actions: preventive_strings,
                opened_at,
            },
        )
        .map_err(map_quality_err)?
        .capa;

    if let Some(d8) = req.disciplines_8d {
        let sanitized = sanitize_capa_8d(d8);
        if capa_8d_has_any_field(&sanitized) {
            capa_record = qe
                .update_capa_8d(db.as_ref(), &qe_actor, &capa_record.id, sanitized)
                .map_err(map_quality_err)?
                .clone();
        }
    }

    let top_linked_eco = req
        .linked_eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            capa_record
                .corrective_actions
                .iter()
                .find_map(|a| a.linked_eco_id.clone())
        });
    let capa_meta = CapaMetaRecord {
        capa_id: capa_record.id.as_str().to_string(),
        linked_eco_id: top_linked_eco,
        action_types,
    };
    if !capa_meta.action_types.is_empty() || capa_meta.linked_eco_id.is_some() {
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_record.id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&capa_meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env]).map_err(map_erp_err_v2)?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "capa.opened",
            "company": company.as_str(),
            "capa_id": capa_record.id.as_str(),
            "actor": principal.actor.id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    created_v2(json!({
        "capa": serialize_capa(&state, Some(&member_names), &capa_record, Some(&capa_meta)),
    }))
}

// ============================================================================
// 6. Closed-Loop MRB Disposition, CAPA Lifecycle & 1-Click Spawn ECO
// ============================================================================

fn parse_mrb_disposition(raw: &str) -> Result<Disposition, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "use_as_is" | "use-as-is" | "concession" => Ok(Disposition::UseAsIs),
        "rework" => Ok(Disposition::Rework),
        "scrap" => Ok(Disposition::Scrap),
        "return_to_vendor" | "return-to-vendor" | "rtv" => Ok(Disposition::ReturnToVendor),
        other => Err(ApiV2Err::validation(format!(
            "invalid MRB disposition '{other}'; expected use_as_is, rework, scrap, or return_to_vendor"
        ))),
    }
}

#[derive(Debug, Deserialize)]
struct DispositionNcrBody {
    #[serde(default)]
    company: Option<String>,
    disposition: String,
    #[serde(default, alias = "notes", alias = "mrb_notes")]
    rationale: Option<String>,
    #[serde(default, alias = "authority", alias = "approved_by")]
    concession_approver: Option<String>,
    #[serde(default)]
    rework_routing_id: Option<String>,
    #[serde(default)]
    vendor_rma_ref: Option<String>,
    #[serde(default)]
    decided_at: Option<String>,
}

async fn post_quality_ncr_disposition(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: DispositionNcrBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let ncr_id = NcrId::new(id.trim());
    let existing = qe
        .ncr(&ncr_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("NCR '{}' not found", ncr_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&existing.plant))?;

    let disposition = parse_mrb_disposition(&req.disposition)?;
    let rationale = req
        .rationale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::validation("Please provide an MRB rationale for this disposition")
        })?
        .to_string();
    let decided_at = match req.decided_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "decided_at")?,
        _ => Utc::now().date_naive(),
    };

    let clean_opt = |opt: Option<String>| -> Option<String> {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let concession_approver = clean_opt(req.concession_approver).or_else(|| {
        (disposition == Disposition::UseAsIs).then(|| principal.display_name.clone())
    });
    let rework_routing_id = clean_opt(req.rework_routing_id).or_else(|| {
        (disposition == Disposition::Rework).then(|| format!("RWK-{}", existing.part_id.as_str()))
    });
    let vendor_rma_ref = clean_opt(req.vendor_rma_ref).or_else(|| {
        (disposition == Disposition::ReturnToVendor)
            .then(|| format!("RMA-{}", existing.id.as_str()))
    });

    let decision = DispositionDecision {
        disposition,
        decided_by: principal.actor.id.clone(),
        decided_at,
        rationale,
        concession_approver,
        rework_routing_id: rework_routing_id.clone(),
        vendor_rma_ref: vendor_rma_ref.clone(),
        financial_impact: None,
    };

    let mut ncr_meta = load_ncr_meta(&db, &company)?;
    let existing_meta = ncr_meta.get(existing.id.as_str()).cloned();

    let out = qe
        .disposition_ncr(db.as_ref(), &qe_actor, &ncr_id, decision)
        .map_err(map_quality_err)?;

    let linked_work_order_id = existing_meta
        .as_ref()
        .and_then(|m| m.work_order_id.clone())
        .or_else(|| out.ncr.work_order_id.clone());
    let quarantined_qty_num = existing_meta
        .as_ref()
        .and_then(|m| m.quarantined_qty.as_deref())
        .and_then(|s| s.parse::<Decimal>().ok())
        .unwrap_or_else(|| {
            if existing_meta
                .as_ref()
                .is_some_and(|m| m.quarantined_in_stock_ledger)
            {
                out.ncr.affected_qty.value
            } else {
                Decimal::ZERO
            }
        });
    let has_physical_quarantine = existing_meta
        .as_ref()
        .is_some_and(|m| m.quarantined_in_stock_ledger && !m.quarantine_released)
        && quarantined_qty_num > Decimal::ZERO;

    let mut quarantine_released = false;
    let mut disposition_movement_event_id: Option<String> = None;
    let mut posted_disposition_je: Option<JournalEntry> = None;
    let mut next_quarantine_status: Option<String> = None;

    if has_physical_quarantine
        && let Ok(stock_ledger) = StockLedger::project(db.as_ref(), &company)
    {
        let saved_sloc = existing_meta
            .as_ref()
            .and_then(|m| m.quarantined_storage_location.as_deref());
        let matched_q_pos = stock_ledger
            .positions()
            .filter(|p| {
                p.key.company == company
                    && p.key.plant == out.ncr.plant
                    && p.key.part_id == out.ncr.part_id
                    && matches!(p.key.bucket, StockBucket::Quarantine)
                    && match out.ncr.lot_id.as_ref() {
                        Some(lot) => p.key.lot_id.as_ref() == Some(lot),
                        None => true,
                    }
                    && match out.ncr.serial_no.as_ref() {
                        Some(sn) => p.key.serial_no.as_ref() == Some(sn),
                        None => p.key.serial_no.is_none(),
                    }
                    && p.on_hand > Decimal::ZERO
            })
            .min_by_key(|p| {
                let sloc_rank = if saved_sloc.is_some_and(|s| p.key.storage_location.as_str() == s)
                {
                    0u8
                } else {
                    1u8
                };
                let qty_rank = if p.on_hand >= quarantined_qty_num { 0u8 } else { 1u8 };
                (sloc_rank, qty_rank, p.key.storage_location.as_str().to_string())
            })
            .cloned();

        if let Some(pos) = matched_q_pos {
            let policy = build_quality_ledger_policy(
                &db,
                &company,
                Some((
                    &out.ncr.part_id,
                    pos.base_unit,
                    pos.valuation_method,
                    pos.inventory_class,
                )),
            )?;
            let movement_date = decided_at.max(out.ncr.opened_at);
            let move_qty = Qty::new(quarantined_qty_num, out.ncr.affected_qty.unit);
            let restore_bucket = existing_meta
                .as_ref()
                .and_then(|m| m.quarantined_source_bucket.clone())
                .unwrap_or(StockBucket::Unrestricted);
            let sys_actor = Actor::system_admin(principal.actor.id.clone());

            match disposition {
                Disposition::UseAsIs => {
                    let mut mvt = MovementRequest::release_from_quarantine(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    mvt.dest_bucket = Some(restore_bucket);
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB UseAsIs release for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, mvt)
                        .map_err(map_erp_err_v2)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    posted_disposition_je = res.journal_entry;
                    next_quarantine_status = Some("released".to_string());
                }
                Disposition::Scrap => {
                    let mut mvt = MovementRequest::scrap(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    mvt.bucket = StockBucket::Quarantine;
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB Scrap write-off for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, mvt)
                        .map_err(map_erp_err_v2)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    posted_disposition_je = res.journal_entry;
                    next_quarantine_status = Some("scrapped".to_string());
                }
                Disposition::ReturnToVendor => {
                    let rma_ref = vendor_rma_ref
                        .clone()
                        .unwrap_or_else(|| format!("RMA-{}", out.ncr.id.as_str()));
                    let mut mvt = MovementRequest::scrap(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        rma_ref.clone(),
                    );
                    mvt.bucket = StockBucket::Quarantine;
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB ReturnToVendor ({rma_ref}) for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, mvt)
                        .map_err(map_erp_err_v2)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    next_quarantine_status = Some("returned_to_vendor".to_string());

                    if res.total_value.amount > Decimal::ZERO {
                        let reclass_seq = db
                            .next_sequence(&format!("JE-RTV-{}", company.as_str()))
                            .map_err(map_erp_err_v2)?;
                        let reclass_je = JournalEntry {
                            id: format!("JE-RTV-{}-{reclass_seq:04}", out.ncr.id.as_str()),
                            company: company.clone(),
                            posting_date: movement_date,
                            document_date: movement_date,
                            period: FiscalPeriod::from_date(movement_date),
                            reference: rma_ref.clone(),
                            source_event_id: Some(res.stock_event_id),
                            reverses_entry_id: None,
                            lines: vec![
                                JournalLine::debit(
                                    accounts::GR_IR_CLEARING,
                                    res.total_value.amount,
                                    res.total_value.currency,
                                    format!(
                                        "MRB ReturnToVendor {rma_ref} claim for NCR {}",
                                        out.ncr.id.as_str()
                                    ),
                                )
                                .with_wbs(out.ncr.wbs_id.clone())
                                .with_part(Some(out.ncr.part_id.clone()), pos.key.lot_id.clone()),
                                JournalLine::credit(
                                    accounts::SCRAP_CYCLE_VARIANCE,
                                    res.total_value.amount,
                                    res.total_value.currency,
                                    format!(
                                        "Reclassify RTV {rma_ref} out of scrap variance ({})",
                                        out.ncr.id.as_str()
                                    ),
                                )
                                .with_wbs(out.ncr.wbs_id.clone())
                                .with_part(Some(out.ncr.part_id.clone()), pos.key.lot_id.clone()),
                            ],
                            posted_by: principal.actor.id.clone(),
                        };
                        append_journal_entry(
                            &db,
                            &principal.actor.id,
                            Some(&out.ncr.plant),
                            &reclass_je,
                        )?;
                        posted_disposition_je = Some(reclass_je);
                    } else {
                        posted_disposition_je = res.journal_entry;
                    }
                }
                Disposition::Rework => {
                    let mut rel_mvt = MovementRequest::release_from_quarantine(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    rel_mvt.dest_bucket = Some(restore_bucket.clone());
                    rel_mvt.lot_id = pos.key.lot_id.clone();
                    rel_mvt.serial_no = pos.key.serial_no.clone();
                    rel_mvt.wbs_id = out.ncr.wbs_id.clone();
                    rel_mvt.order_id = linked_work_order_id.clone();
                    rel_mvt.reason = Some(format!(
                        "MRB Rework release from quarantine for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let _ = LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, rel_mvt)
                        .map_err(map_erp_err_v2)?;

                    let rework_order_id = linked_work_order_id
                        .clone()
                        .or(rework_routing_id.clone())
                        .unwrap_or_else(|| format!("RWK-{}", out.ncr.id.as_str()));
                    let mut wip_mvt = MovementRequest::goods_issue_to_order(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        rework_order_id,
                    );
                    wip_mvt.bucket = restore_bucket.clone();
                    wip_mvt.lot_id = pos.key.lot_id.clone();
                    wip_mvt.serial_no = pos.key.serial_no.clone();
                    wip_mvt.wbs_id = restore_bucket
                        .wbs_id()
                        .cloned()
                        .or_else(|| out.ncr.wbs_id.clone());
                    wip_mvt.reason = Some(format!(
                        "MRB Rework issue to WIP for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let wip_res =
                        LedgerService::post_movement(db.as_ref(), &sys_actor, &policy, wip_mvt)
                            .map_err(map_erp_err_v2)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(wip_res.stock_event_id.to_string());
                    posted_disposition_je = wip_res.journal_entry;
                    next_quarantine_status = Some("rework".to_string());
                }
            }
        }
    }

    // Clear WorkOrderStatus::OnHold when no other open NCR holds the same work order.
    let mut wo_quality_hold_released = false;
    let mut restored_wo_status: Option<WorkOrderStatus> = None;
    if let Some(ref wo_id) = linked_work_order_id {
        let other_open_ncr_holds_wo = qe.ncrs().values().any(|other| {
            other.id != out.ncr.id
                && other.status == NcrStatus::Open
                && ncr_meta
                    .get(other.id.as_str())
                    .and_then(|m| m.work_order_id.as_deref())
                    .or(other.work_order_id.as_deref())
                    == Some(wo_id.as_str())
        });
        if !other_open_ncr_holds_wo {
            let target_status = existing_meta
                .as_ref()
                .and_then(|m| m.prior_work_order_status)
                .or_else(|| {
                    ncr_meta
                        .values()
                        .filter(|m| m.work_order_id.as_deref() == Some(wo_id.as_str()))
                        .find_map(|m| m.prior_work_order_status)
                })
                .filter(|st| {
                    !matches!(
                        st,
                        WorkOrderStatus::OnHold
                            | WorkOrderStatus::Completed
                            | WorkOrderStatus::Closed
                            | WorkOrderStatus::Cancelled
                    )
                })
                .unwrap_or(WorkOrderStatus::Released);
            let (released, rel_plant) = db
                .with_writer_tx(|tx| {
                    if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                        && stored.data.company == company
                        && stored.data.status == WorkOrderStatus::OnHold
                    {
                        stored.data.status = target_status;
                        let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                        return Ok((true, Some(stored.data.plant_id.clone())));
                    }
                    Ok((false, None))
                })
                .map_err(map_erp_err_v2)?;

            if released {
                wo_quality_hold_released = true;
                restored_wo_status = Some(target_status);
                let rel_env = EventEnvelope::new(
                    company.clone(),
                    rel_plant.or_else(|| Some(out.ncr.plant.clone())),
                    &principal.actor.id,
                    QUALITY_WRITER_ID,
                    "wo",
                    wo_id,
                    "wo.quality_hold_released",
                    json!({
                        "work_order_id": wo_id,
                        "ncr_id": out.ncr.id.as_str(),
                        "disposition": disposition,
                        "restored_status": target_status,
                        "released_by": principal.actor.id,
                        "released_at": decided_at.to_string(),
                    }),
                );
                db.append(&[rel_env]).map_err(map_erp_err_v2)?;
                state.publish_tenant_event(
                    &tenant,
                    json!({
                        "kind": "wo.quality_hold_released",
                        "company": company.as_str(),
                        "work_order_id": wo_id,
                        "ncr_id": out.ncr.id.as_str(),
                        "restored_status": target_status,
                        "actor": principal.actor.id,
                    }),
                );
            }
        }
    }

    if quarantine_released || posted_disposition_je.is_some() {
        let mut updated_meta = existing_meta.unwrap_or_else(|| NcrMetaRecord {
            ncr_id: out.ncr.id.as_str().to_string(),
            ..Default::default()
        });
        updated_meta.ncr_id = out.ncr.id.as_str().to_string();
        if quarantine_released {
            updated_meta.quarantine_released = true;
            updated_meta.quarantine_status = next_quarantine_status;
        }
        if disposition_movement_event_id.is_some() {
            updated_meta.disposition_movement_event_id = disposition_movement_event_id.clone();
        }
        if let Some(ref je) = posted_disposition_je {
            updated_meta.disposition_journal_entry_id = Some(je.id.clone());
        }
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(out.ncr.plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "ncr",
            out.ncr.id.as_str(),
            EVENT_NCR_META,
            serde_json::to_value(&updated_meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing NCR meta: {e}")))?,
        );
        db.append(&[meta_env]).map_err(map_erp_err_v2)?;
        ncr_meta.insert(out.ncr.id.as_str().to_string(), updated_meta);
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "ncr.dispositioned",
            "company": company.as_str(),
            "ncr_id": out.ncr.id.as_str(),
            "disposition": disposition,
            "quarantine_released": quarantine_released,
            "work_order_hold_released": wo_quality_hold_released,
            "actor": principal.user_id,
        }),
    );

    let opened_by_name = resolve_quality_actor_name(&state, None, &out.ncr.opened_by);
    ok_v2(json!({
        "ncr": serialize_ncr(&out.ncr, ncr_meta.get(out.ncr.id.as_str()), opened_by_name),
        "journal_entry": posted_disposition_je,
        "quarantine_released": quarantine_released,
        "stock_movement_event_id": disposition_movement_event_id,
        "work_order_hold_released": wo_quality_hold_released,
        "restored_work_order_status": restored_wo_status,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct CompleteCapaActionBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    linked_eco_id: Option<String>,
}

async fn post_quality_capa_complete_action(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id, action_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: CompleteCapaActionBody = if body.is_empty() {
        CompleteCapaActionBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&existing.plant))?;

    let completed_at = match req.completed_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "completed_at")?,
        _ => Utc::now().date_naive(),
    };
    let linked_eco_id = req
        .linked_eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let updated = qe
        .complete_corrective_action(
            db.as_ref(),
            &qe_actor,
            &capa_id,
            action_id.trim(),
            completed_at,
            linked_eco_id.clone(),
        )
        .map_err(map_quality_err)?
        .clone();

    if let Some(ref eco_id) = linked_eco_id {
        let prev_meta = load_capa_meta(&db, &company)?.remove(capa_id.as_str());
        let meta = CapaMetaRecord {
            capa_id: capa_id.as_str().to_string(),
            linked_eco_id: Some(eco_id.clone()),
            action_types: prev_meta.map(|m| m.action_types).unwrap_or_default(),
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(existing.plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env]).map_err(map_erp_err_v2)?;
    }

    let capa_meta = load_capa_meta(&db, &company)?;
    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "capa.action_completed",
            "company": company.as_str(),
            "capa_id": updated.id.as_str(),
            "action_id": action_id.trim(),
            "linked_eco_id": linked_eco_id,
            "actor": principal.user_id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    ok_v2(json!({
        "capa": serialize_capa(&state, Some(&member_names), &updated, capa_meta.get(updated.id.as_str())),
    }))
}

fn clean_opt_str(v: Option<String>) -> Option<String> {
    v.and_then(|s| {
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

fn sanitize_capa_8d(d: Capa8dDisciplines) -> Capa8dDisciplines {
    Capa8dDisciplines {
        d1_team: clean_opt_str(d.d1_team),
        d2_problem_statement: clean_opt_str(d.d2_problem_statement),
        d3_containment: clean_opt_str(d.d3_containment),
        d4_root_cause_method: clean_opt_str(d.d4_root_cause_method),
        d5_chosen_corrective_action: clean_opt_str(d.d5_chosen_corrective_action),
        d6_implementation_notes: clean_opt_str(d.d6_implementation_notes),
        d7_preventive_measures: clean_opt_str(d.d7_preventive_measures),
        d8_team_recognition: clean_opt_str(d.d8_team_recognition),
    }
}

fn capa_8d_has_any_field(d: &Capa8dDisciplines) -> bool {
    d.d1_team.is_some()
        || d.d2_problem_statement.is_some()
        || d.d3_containment.is_some()
        || d.d4_root_cause_method.is_some()
        || d.d5_chosen_corrective_action.is_some()
        || d.d6_implementation_notes.is_some()
        || d.d7_preventive_measures.is_some()
        || d.d8_team_recognition.is_some()
}

fn merge_opt_text_field(base: Option<String>, patch: Option<String>) -> Option<String> {
    match patch {
        None => base,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
    }
}

fn capa_8d_has_any_patch(d: &Capa8dDisciplines) -> bool {
    d.d1_team.is_some()
        || d.d2_problem_statement.is_some()
        || d.d3_containment.is_some()
        || d.d4_root_cause_method.is_some()
        || d.d5_chosen_corrective_action.is_some()
        || d.d6_implementation_notes.is_some()
        || d.d7_preventive_measures.is_some()
        || d.d8_team_recognition.is_some()
}

fn merge_capa_8d(base: Option<Capa8dDisciplines>, patch: Capa8dDisciplines) -> Capa8dDisciplines {
    let base = sanitize_capa_8d(base.unwrap_or_default());
    Capa8dDisciplines {
        d1_team: merge_opt_text_field(base.d1_team, patch.d1_team),
        d2_problem_statement: merge_opt_text_field(
            base.d2_problem_statement,
            patch.d2_problem_statement,
        ),
        d3_containment: merge_opt_text_field(base.d3_containment, patch.d3_containment),
        d4_root_cause_method: merge_opt_text_field(
            base.d4_root_cause_method,
            patch.d4_root_cause_method,
        ),
        d5_chosen_corrective_action: merge_opt_text_field(
            base.d5_chosen_corrective_action,
            patch.d5_chosen_corrective_action,
        ),
        d6_implementation_notes: merge_opt_text_field(
            base.d6_implementation_notes,
            patch.d6_implementation_notes,
        ),
        d7_preventive_measures: merge_opt_text_field(
            base.d7_preventive_measures,
            patch.d7_preventive_measures,
        ),
        d8_team_recognition: merge_opt_text_field(
            base.d8_team_recognition,
            patch.d8_team_recognition,
        ),
    }
}

#[derive(Debug, Default, Deserialize)]
struct UpdateCapa8dBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "eco_id")]
    linked_eco_id: Option<String>,
    #[serde(default)]
    disciplines_8d: Option<Capa8dDisciplines>,
    #[serde(default)]
    d1_team: Option<String>,
    #[serde(default)]
    d2_problem_statement: Option<String>,
    #[serde(default)]
    d3_containment: Option<String>,
    #[serde(default)]
    d4_root_cause_method: Option<String>,
    #[serde(default)]
    d5_chosen_corrective_action: Option<String>,
    #[serde(default)]
    d6_implementation_notes: Option<String>,
    #[serde(default)]
    d7_preventive_measures: Option<String>,
    #[serde(default)]
    d8_team_recognition: Option<String>,
}

async fn patch_quality_capa_8d(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: UpdateCapa8dBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&existing.plant))?;

    let has_nested_patch = req
        .disciplines_8d
        .as_ref()
        .is_some_and(capa_8d_has_any_patch);
    let mut merged = existing.disciplines_8d.clone();
    if let Some(nested) = req.disciplines_8d {
        merged = Some(merge_capa_8d(merged, nested));
    }
    let flat_patch = Capa8dDisciplines {
        d1_team: req.d1_team,
        d2_problem_statement: req.d2_problem_statement,
        d3_containment: req.d3_containment,
        d4_root_cause_method: req.d4_root_cause_method,
        d5_chosen_corrective_action: req.d5_chosen_corrective_action,
        d6_implementation_notes: req.d6_implementation_notes,
        d7_preventive_measures: req.d7_preventive_measures,
        d8_team_recognition: req.d8_team_recognition,
    };
    let has_flat_patch = capa_8d_has_any_patch(&flat_patch);
    let has_8d_patch = has_nested_patch || has_flat_patch;
    let has_eco_patch = req.linked_eco_id.is_some();
    let final_8d = merge_capa_8d(merged, flat_patch);
    if !has_8d_patch && !has_eco_patch {
        return Err(ApiV2Err::bad_request(
            "Provide at least one 8D discipline field (d1_team..d8_team_recognition) or linked_eco_id",
        ));
    }

    let updated = if has_8d_patch {
        qe.update_capa_8d(db.as_ref(), &qe_actor, &capa_id, final_8d)
            .map_err(map_quality_err)?
            .clone()
    } else {
        existing.clone()
    };

    if let Some(raw_eco_id) = req.linked_eco_id.as_deref() {
        let trimmed_eco = raw_eco_id.trim();
        let existing_meta = load_capa_meta(&db, &company)?;
        let action_types = existing_meta
            .get(capa_id.as_str())
            .map(|m| m.action_types.clone())
            .unwrap_or_default();
        let meta = CapaMetaRecord {
            capa_id: capa_id.as_str().to_string(),
            linked_eco_id: Some(trimmed_eco.to_string()),
            action_types,
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(existing.plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env]).map_err(map_erp_err_v2)?;
    }

    let capa_meta = load_capa_meta(&db, &company)?;
    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "capa.8d_updated",
            "company": company.as_str(),
            "capa_id": updated.id.as_str(),
            "actor": principal.user_id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    ok_v2(json!({
        "capa": serialize_capa(&state, Some(&member_names), &updated, capa_meta.get(updated.id.as_str())),
    }))
}

fn default_true_effective() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct VerifyCloseCapaBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    verified_by: Option<String>,
    #[serde(default)]
    verified_at: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default = "default_true_effective")]
    effective: bool,
    #[serde(default)]
    evidence_inspection_ids: Vec<String>,
    #[serde(default)]
    notes: Option<String>,
}

async fn post_quality_capa_verify_close(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_capa_verify_close_role(&principal)?;
    let req: VerifyCloseCapaBody = if body.is_empty() {
        VerifyCloseCapaBody {
            effective: true,
            ..Default::default()
        }
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(&principal, &company, Some(&existing.plant))?;

    let method = req
        .method
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let notes = req.notes.unwrap_or_default().trim().to_string();
    let evidence_inspection_ids: Vec<String> = req
        .evidence_inspection_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if method.is_empty() || (notes.is_empty() && evidence_inspection_ids.is_empty()) {
        return Err(ApiV2Err {
            status: StatusCode::BAD_REQUEST,
            code: "CAPA_VERIFICATION_REQUIRED",
            message: format!(
                "Cannot close CAPA '{}': a non-empty verification method and either objective verification notes or evidence_inspection_ids are required",
                capa_id.as_str()
            ),
            details: json!({ "capa_id": capa_id.as_str() }),
        });
    }

    let capa_meta = load_capa_meta(&db, &company)?;
    let is_eco_implemented = |eco_id: &str| -> bool {
        match db.get_eco(eco_id) {
            Ok(Some(row)) => {
                row.company == company && row.status.trim().eq_ignore_ascii_case("implemented")
            }
            _ => false,
        }
    };
    if let Some(meta_eco_id) = capa_meta
        .get(capa_id.as_str())
        .and_then(|m| m.linked_eco_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !is_eco_implemented(meta_eco_id)
    {
        let eco_status = db
            .get_eco(meta_eco_id)
            .ok()
            .flatten()
            .filter(|r| r.company == company)
            .map(|r| r.status)
            .unwrap_or_else(|| "not_found".to_string());
        return Err(ApiV2Err {
            status: StatusCode::CONFLICT,
            code: "CAPA_LINKED_ECO_NOT_IMPLEMENTED",
            message: format!(
                "Cannot close CAPA '{}': linked ECO '{}' is currently '{}' and must be Implemented before CAPA closure",
                capa_id.as_str(),
                meta_eco_id,
                eco_status
            ),
            details: json!({
                "capa_id": capa_id.as_str(),
                "linked_eco_id": meta_eco_id,
                "eco_status": eco_status,
            }),
        });
    }

    let verified_at = match req.verified_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "verified_at")?,
        _ => Utc::now().date_naive(),
    };
    let _ = req.verified_by;
    let verified_by = state
        .auth
        .store()
        .get_user_by_id(&principal.user_id)
        .ok()
        .flatten()
        .map(|u| u.display_name.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let actor_dn = principal.actor.display_name.trim();
            if !actor_dn.is_empty() {
                actor_dn.to_string()
            } else {
                principal.display_name.clone()
            }
        });
    let verification = EffectivenessVerification {
        verified_by,
        verified_at,
        method,
        effective: req.effective,
        evidence_inspection_ids,
        notes,
    };

    let out = qe
        .verify_and_close_capa_with_eco_gate(
            db.as_ref(),
            &qe_actor,
            &capa_id,
            verification,
            is_eco_implemented,
        )
        .map_err(|err| {
            if let ErpError::Validation(ref msg) = err
                && msg.contains("is not yet Implemented")
            {
                return ApiV2Err {
                    status: StatusCode::CONFLICT,
                    code: "CAPA_LINKED_ECO_NOT_IMPLEMENTED",
                    message: msg.clone(),
                    details: json!({ "capa_id": capa_id.as_str() }),
                };
            }
            map_quality_err(err)
        })?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "capa.closed",
            "company": company.as_str(),
            "capa_id": out.capa.id.as_str(),
            "closed_ncrs": out.closed_ncrs,
            "actor": principal.user_id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    ok_v2(json!({
        "capa": serialize_capa(&state, Some(&member_names), &out.capa, capa_meta.get(out.capa.id.as_str())),
        "closed_ncrs": out.closed_ncrs,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct SpawnQualityEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    from_rev: Option<String>,
    #[serde(default)]
    to_rev: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    affected_op_seq: Option<u32>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default)]
    routing_changes: Vec<EcoRoutingChangeRecord>,
}

#[allow(clippy::too_many_arguments)]
fn spawn_eco_from_quality(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    plant: &PlantId,
    principal: &bomcad_auth::AuthenticatedPrincipal,
    req: SpawnQualityEcoBody,
    default_part_id: PartId,
    default_from_rev: Revision,
    default_title: String,
    source_ncr_id: Option<String>,
    source_capa_id: Option<String>,
    wbs_id: Option<WbsId>,
) -> Result<(EcoRecord, Option<u32>), ApiV2Err> {
    let part_id = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new)
        .unwrap_or(default_part_id);

    let item_rev = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?
                .and_then(|s| s.data.revision))
        })
        .map_err(map_erp_err_v2)?;
    let from_rev = req
        .from_rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .or(item_rev)
        .unwrap_or(default_from_rev);
    let to_rev = req
        .to_rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .unwrap_or_else(|| Revision::new(bump_quality_rev(from_rev.as_str())));

    let eco_id = match req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("ECO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("ECO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or(default_title);

    let workflows = crate::v2::cad_routes::ensure_default_eco_workflows(db, company)?;
    let requested_wf_id = req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolved_workflow = if let Some(req_wf) = requested_wf_id {
        db.get_eco_workflow(req_wf)
            .map_err(map_erp_err_v2)?
            .filter(|w| w.company == *company)
            .or_else(|| workflows.iter().find(|w| w.workflow_id == req_wf).cloned())
    } else {
        workflows
            .iter()
            .find(|w| w.lane.eq_ignore_ascii_case("quality_capa_fix"))
            .or_else(|| workflows.iter().find(|w| w.workflow_id == "WF-CAPA-FIX"))
            .or_else(|| workflows.iter().find(|w| w.is_default))
            .or_else(|| workflows.first())
            .cloned()
    };
    let workflow_id = resolved_workflow
        .as_ref()
        .map(|w| w.workflow_id.clone())
        .or_else(|| requested_wf_id.map(ToOwned::to_owned))
        .unwrap_or_else(|| "WF-CAPA-FIX".to_string());
    let lane = resolved_workflow
        .as_ref()
        .map(|w| w.lane.clone())
        .unwrap_or_else(|| "quality_capa_fix".to_string());

    let eco = EcoRecord {
        eco_id: eco_id.clone(),
        company: company.clone(),
        part_id: part_id.clone(),
        from_rev,
        to_rev,
        title,
        reason: Some("quality_defect".to_string()),
        status: "draft".to_string(),
        process_kind: Some("subtractive_cnc".to_string()),
        before_file_id: None,
        after_file_id: None,
        affected_op_seq: req.affected_op_seq,
        held_work_orders: Vec::new(),
        stale_nc_programs: Vec::new(),
        bom_changes: req.bom_changes,
        effective_date: None,
        routing_changes: req.routing_changes,
        sales_order_id: None,
        customer_id: None,
        wbs_id,
        source_ncr_id: source_ncr_id.clone(),
        source_capa_id: source_capa_id.clone(),
        workflow_id: Some(workflow_id),
        lane: Some(lane),
        priority: req
            .priority
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| Some("high".to_string())),
        assignee: req
            .assignee
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        due_date: None,
        external_issue_key: None,
        drafted_by: Some(principal.user_id.clone()),
        rejected_reason: None,
        changes_requested_note: None,
        created_at: Some(Utc::now().to_rfc3339()),
    };

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        QUALITY_WRITER_ID,
        "eco",
        &eco_id,
        "eco.created",
        serde_json::to_value(&eco)
            .map_err(|e| ApiV2Err::internal(format!("serializing eco.created: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    let workflow_version = if let Some(ref wf) = resolved_workflow {
        let snap = crate::v2::cad_routes::capture_eco_workflow_snapshot(
            db,
            company,
            &principal.actor.id,
            &eco_id,
            wf,
        )?;
        Some(snap.version)
    } else {
        None
    };

    if let Some(ref nid) = source_ncr_id {
        let mut ncr_meta = load_ncr_meta(db, company)?.remove(nid).unwrap_or_default();
        ncr_meta.ncr_id = nid.clone();
        ncr_meta.linked_eco_id = Some(eco_id.clone());
        let ncr_meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "ncr",
            nid,
            EVENT_NCR_META,
            serde_json::to_value(&ncr_meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing NCR meta: {e}")))?,
        );
        db.append(&[ncr_meta_env]).map_err(map_erp_err_v2)?;
    }

    if let Some(ref cid) = source_capa_id {
        let prev_capa_meta = load_capa_meta(db, company)?.remove(cid);
        let meta = CapaMetaRecord {
            capa_id: cid.clone(),
            linked_eco_id: Some(eco_id.clone()),
            action_types: prev_capa_meta.map(|m| m.action_types).unwrap_or_default(),
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &principal.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            cid,
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| ApiV2Err::internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env]).map_err(map_erp_err_v2)?;
    }

    state.publish_tenant_event(
        tenant,
        json!({
            "kind": "eco.created",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "part_id": part_id.as_str(),
            "source_ncr_id": source_ncr_id,
            "source_capa_id": source_capa_id,
            "workflow_version": workflow_version,
            "actor": principal.user_id,
        }),
    );

    Ok((eco, workflow_version))
}

async fn post_quality_ncr_spawn_eco(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: SpawnQualityEcoBody = if body.is_empty() {
        SpawnQualityEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let ncr_id = NcrId::new(id.trim());
    let ncr = qe
        .ncr(&ncr_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("NCR '{}' not found", ncr_id.as_str())))?;
    let _ = enforce_quality_or_eng_write(&principal, &company, Some(&ncr.plant))?;

    let default_title = format!(
        "Quality Fix for {} ({}): {}",
        ncr.id.as_str(),
        ncr.part_id.as_str(),
        ncr.description
    );
    let source_capa_id = ncr.capa_id.as_ref().map(|c| c.as_str().to_string());
    let (eco, workflow_version) = spawn_eco_from_quality(
        &state,
        &tenant,
        &db,
        &company,
        &ncr.plant,
        &principal,
        req,
        ncr.part_id.clone(),
        ncr.revision.clone(),
        default_title,
        Some(ncr.id.as_str().to_string()),
        source_capa_id,
        ncr.wbs_id.clone(),
    )?;

    let ncr_meta = load_ncr_meta(&db, &company)?;
    let opened_by_name = resolve_quality_actor_name(&state, None, &ncr.opened_by);
    created_v2(json!({
        "eco_id": eco.eco_id,
        "eco": eco,
        "workflow_version": workflow_version,
        "linked_eco_id": eco.eco_id,
        "ncr": serialize_ncr(&ncr, ncr_meta.get(ncr.id.as_str()), opened_by_name),
    }))
}

async fn post_quality_capa_spawn_eco(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_quality_write_role(&principal)?;
    let req: SpawnQualityEcoBody = if body.is_empty() {
        SpawnQualityEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let qe = hydrate_quality_engine(&db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let capa = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let _ = enforce_quality_or_eng_write(&principal, &company, Some(&capa.plant))?;

    let linked_ncr = capa.ncr_ids.first().and_then(|nid| qe.ncr(nid)).cloned();
    let default_part = linked_ncr
        .as_ref()
        .map(|n| n.part_id.clone())
        .unwrap_or_else(|| PartId::new("PART-CAPA"));
    let default_rev = linked_ncr
        .as_ref()
        .map(|n| n.revision.clone())
        .unwrap_or_else(|| Revision::new("A"));
    let default_title = format!("CAPA Fix ({}): {}", capa.id.as_str(), capa.root_cause);
    let source_ncr_id = linked_ncr.as_ref().map(|n| n.id.as_str().to_string());
    let wbs_id = linked_ncr.and_then(|n| n.wbs_id);

    let (eco, workflow_version) = spawn_eco_from_quality(
        &state,
        &tenant,
        &db,
        &company,
        &capa.plant,
        &principal,
        req,
        default_part,
        default_rev,
        default_title,
        source_ncr_id,
        Some(capa.id.as_str().to_string()),
        wbs_id,
    )?;

    let capa_meta = load_capa_meta(&db, &company)?;
    let member_names = build_member_display_name_map(&state, &tenant);
    created_v2(json!({
        "eco_id": eco.eco_id,
        "eco": eco,
        "workflow_version": workflow_version,
        "linked_eco_id": eco.eco_id,
        "capa": serialize_capa(&state, Some(&member_names), &capa, capa_meta.get(capa.id.as_str())),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, header};
    use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
    use bomcad_erp_core::StorageLocation;
    use bomcad_platform_db::TenantFileRow;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn req_json(
        app: &Router,
        method: Method,
        uri: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, cookie);
        let req_body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn engineer_can_run_mrb_capa_spawn_eco_and_seed_plan_from_balloons() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@qm.example", "Admin", "AdminPass!2026")
            .unwrap();
        let eng = state
            .auth
            .register_user("kelly@qm.example", "Kelly Engineer", "EngPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@qm.example", "Quinn QA", "QaPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("aud@qm.example", "Auditor", "AudPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("admin@qm.example", "AdminPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);

        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "qm-test",
                "legal_name": "QM Test Corp",
                "company_code": "QM01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(&eng.user_id, "qm-test", vec![Role::Engineer], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(
                &qa.user_id,
                "qm-test",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(
                &auditor.user_id,
                "qm-test",
                vec![Role::Auditor],
                vec![],
                vec![],
            )
            .unwrap();

        let eng_sess = state
            .auth
            .authenticate_password("kelly@qm.example", "EngPass!2026")
            .unwrap();
        let eng_cookie = format!("{SESSION_COOKIE_NAME}={}", eng_sess.raw_token);
        let qa_sess = state
            .auth
            .authenticate_password("quinn@qm.example", "QaPass!2026")
            .unwrap();
        let qa_cookie = format!("{SESSION_COOKIE_NAME}={}", qa_sess.raw_token);
        let aud_sess = state
            .auth
            .authenticate_password("aud@qm.example", "AudPass!2026")
            .unwrap();
        let aud_cookie = format!("{SESSION_COOKIE_NAME}={}", aud_sess.raw_token);

        // 1. Engineer opens NCR, dispositions MRB, and spawns ECO (linked_eco_id persists on GET).
        let (st_ncr, ncr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qm-test/quality/ncrs",
            &eng_cookie,
            Some(json!({
                "company": "QM01",
                "part_id": "VALVE-BODY-10",
                "work_order_id": "WO-9001",
                "severity": "major",
                "description": "Bore oversize by 0.04 mm"
            })),
        )
        .await;
        assert_eq!(st_ncr, StatusCode::CREATED, "{ncr_res}");
        let ncr_id = ncr_res["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        // Auditor is still blocked on MRB disposition.
        let (st_aud, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qm-test/quality/ncrs/{ncr_id}/disposition"),
            &aud_cookie,
            Some(json!({
                "company": "QM01",
                "disposition": "rework",
                "rationale": "Attempt by auditor"
            })),
        )
        .await;
        assert_eq!(st_aud, StatusCode::FORBIDDEN);

        let (st_disp, disp_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qm-test/quality/ncrs/{ncr_id}/disposition"),
            &eng_cookie,
            Some(json!({
                "company": "QM01",
                "disposition": "rework",
                "rationale": "Re-ream bore with new fixture"
            })),
        )
        .await;
        assert_eq!(st_disp, StatusCode::OK, "{disp_res}");

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qm-test/quality/ncrs/{ncr_id}/spawn-eco"),
            &eng_cookie,
            Some(json!({ "company": "QM01" })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");
        let eco_id = eco_res["data"]["linked_eco_id"].as_str().unwrap().to_string();
        assert_eq!(eco_res["data"]["eco_id"], eco_id);
        assert_eq!(eco_res["data"]["workflow_version"], 1);
        assert_eq!(eco_res["data"]["ncr"]["linked_eco_id"], eco_id);
        assert_eq!(eco_res["data"]["ncr"]["work_order_id"], "WO-9001");

        // Verify spawned ECO pinned an immutable workflow snapshot event.
        let db_check = state.open_tenant_for_master("qm-test").unwrap();
        let snap_events = db_check
            .query(&EventFilter {
                company: Some(CompanyCode::new("QM01")),
                aggregate_type: Some("eco".to_string()),
                aggregate_id: Some(eco_id.clone()),
                event_type: Some("eco.workflow_snapshot_captured".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(snap_events.len(), 1);
        assert_eq!(snap_events[0].payload["workflow_id"], "WF-CAPA-FIX");

        // Reload GET /quality/ncrs and confirm linked_eco_id + work_order_id persist.
        let (st_list, list_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/qm-test/quality/ncrs?company=QM01",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        let persisted = list_res["data"]["ncrs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["ncr_id"] == ncr_id)
            .unwrap();
        assert_eq!(persisted["linked_eco_id"], eco_id);
        assert_eq!(persisted["work_order_id"], "WO-9001");

        // 2. Engineer opens CAPA with both corrective and preventive actions, completes & closes.
        let (st_capa, capa_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qm-test/quality/capas",
            &eng_cookie,
            Some(json!({
                "company": "QM01",
                "ncr_id": ncr_id,
                "root_cause": "Worn boring bar insert",
                "corrective_actions": [
                    {
                        "action_id": "CA-1",
                        "description": "Replace boring bar insert and inspect lot",
                        "action_type": "corrective"
                    },
                    {
                        "action_id": "PA-1",
                        "description": "Add tool-life counter alarm at 500 cycles",
                        "action_type": "preventive"
                    }
                ]
            })),
        )
        .await;
        assert_eq!(st_capa, StatusCode::CREATED, "{capa_res}");
        let capa_id = capa_res["data"]["capa"]["capa_id"].as_str().unwrap().to_string();
        let actions = capa_res["data"]["capa"]["corrective_actions"].as_array().unwrap();
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0]["action_type"], "corrective");
        assert_eq!(actions[1]["action_type"], "preventive");

        for aid in ["CA-1", "PA-1"] {
            let (st_c, c_res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/qm-test/quality/capas/{capa_id}/actions/{aid}/complete"),
                &eng_cookie,
                Some(json!({ "company": "QM01" })),
            )
            .await;
            assert_eq!(st_c, StatusCode::OK, "{c_res}");
        }

        // Engineer cannot self-verify or close a CAPA; QualityInspector verifies and server derives verified_by.
        let (st_eng_deny, eng_deny_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qm-test/quality/capas/{capa_id}/verify-close"),
            &eng_cookie,
            Some(json!({
                "company": "QM01",
                "effective": true,
                "verified_by": "Spoofed Signer",
                "method": "SPC 30-piece capability run",
                "notes": "Cpk 1.72 verified across 30 consecutive bores"
            })),
        )
        .await;
        assert_eq!(st_eng_deny, StatusCode::FORBIDDEN, "{eng_deny_res}");

        let (st_cl, cl_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qm-test/quality/capas/{capa_id}/verify-close"),
            &qa_cookie,
            Some(json!({
                "company": "QM01",
                "effective": true,
                "verified_by": "Spoofed Impostor",
                "method": "SPC 30-piece capability run",
                "notes": "Cpk 1.72 verified across 30 consecutive bores"
            })),
        )
        .await;
        assert_eq!(st_cl, StatusCode::OK, "{cl_res}");
        assert_eq!(cl_res["data"]["capa"]["status"], "closed");
        assert_eq!(
            cl_res["data"]["capa"]["verification"]["verified_by"],
            "Quinn QA"
        );

        // 3. Seed Inspection Plan characteristics directly from persisted 2D drawing balloons.
        let db = state.open_tenant_for_master("qm-test").unwrap();
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-DWG-01".to_string(),
            company: CompanyCode::new("QM01"),
            filename: "VALVE-BODY-10_RevA.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            sha256: "abc123".to_string(),
            size_bytes: 128,
            storage_rel_path: "files/abc123".to_string(),
            linked_entity_kind: Some("item".to_string()),
            linked_entity_id: Some("VALVE-BODY-10".to_string()),
            uploaded_by: eng.user_id.clone(),
            created_at: Utc::now().to_rfc3339(),
            doc_number: Some("DWG-10".to_string()),
            revision: Some("A".to_string()),
            pdm_state: "released".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .unwrap();
        db.upsert_drawing_balloon(&DrawingBalloonRow {
            id: "BLN-1".to_string(),
            file_id: "FILE-DWG-01".to_string(),
            company: CompanyCode::new("QM01"),
            plan_id: None,
            characteristic_id: Some("BORE-ID".to_string()),
            balloon_no: 1,
            page: 1,
            x_pct: 42.0,
            y_pct: 55.0,
            label: "Ø38.100 ±0.013 mm Critical Bore".to_string(),
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        let (st_plan, plan_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qm-test/quality/plans",
            &eng_cookie,
            Some(json!({
                "company": "QM01",
                "part_id": "VALVE-BODY-10",
                "revision": "A",
                "import_from_drawing_file_id": "FILE-DWG-01"
            })),
        )
        .await;
        assert_eq!(st_plan, StatusCode::CREATED, "{plan_res}");
        assert_eq!(plan_res["data"]["imported_balloon_count"], 1);
        let chars = plan_res["data"]["plan"]["characteristics"].as_array().unwrap();
        assert_eq!(chars.len(), 1);
        assert_eq!(chars[0]["id"], "BORE-ID");
        assert_eq!(chars[0]["nominal_mm"], "38.100");
        assert_eq!(chars[0]["tol_plus_mm"], "0.013");
        assert_eq!(chars[0]["critical"], true);
        let _ = admin;
    }

    #[tokio::test]
    async fn ncr_physical_quarantine_gl_1340_wo_hold_rbac_and_capa_8d_eco_hard_gate() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@qgate.example", "Admin", "AdminPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@qgate.example", "Quinn QA", "QaPass!2026")
            .unwrap();
        let wh = state
            .auth
            .register_user("wes@qgate.example", "Wes Warehouse", "WhPass!2026")
            .unwrap();
        let shop = state
            .auth
            .register_user("sam@qgate.example", "Sam ShopFloor", "ShopPass!2026")
            .unwrap();

        let admin_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("admin@qgate.example", "AdminPass!2026")
                .unwrap()
                .raw_token
        );
        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "qgate-org",
                "legal_name": "QGate Mfg Corp",
                "company_code": "QG01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(
                &qa.user_id,
                "qgate-org",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(
                &wh.user_id,
                "qgate-org",
                vec![Role::WarehouseOperator],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(
                &shop.user_id,
                "qgate-org",
                vec![Role::ShopFloorOperator],
                vec![],
                vec![],
            )
            .unwrap();

        let qa_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("quinn@qgate.example", "QaPass!2026")
                .unwrap()
                .raw_token
        );
        let wh_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("wes@qgate.example", "WhPass!2026")
                .unwrap()
                .raw_token
        );
        let shop_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("sam@qgate.example", "ShopPass!2026")
                .unwrap()
                .raw_token
        );

        // 1. Seed item master, unrestricted stock (10 EA @ $25), and open WO.
        let db = state.open_tenant_for_master("qgate-org").unwrap();
        let co = CompanyCode::new("QG01");
        let plant = default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        db.with_writer_tx(|tx| {
            let item = ItemRecord {
                id: PartId::new("PUMP-HOUSING-9"),
                company: co.clone(),
                sku: "PUMP-HOUSING-9".to_string(),
                name: "Pump Housing Casting".to_string(),
                description: "Cast aluminum housing".to_string(),
                kind: ItemKind::Manufactured,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(25),
                default_sell_price: Decimal::from(80),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            let _ = MasterStore::create(tx, &item)?;
            let wo = WorkOrderRecord {
                id: "WO-QG-100".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("PUMP-HOUSING-9"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(10),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: None,
                routing_id: None,
                start_date: today,
                due_date: today + Duration::days(7),
                status: WorkOrderStatus::InProgress,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .unwrap();

        let policy = build_quality_ledger_policy(&db, &co, None).unwrap();
        let gr = MovementRequest::goods_receipt_po(
            co.clone(),
            plant.clone(),
            StorageLocation::new("MAIN"),
            PartId::new("PUMP-HOUSING-9"),
            Qty::new(Decimal::from(10), Unit::Ea),
            Decimal::from(25),
            today,
            "PO-SEED-1",
        )
        .with_lot("LOT-H9");
        LedgerService::post_movement(db.as_ref(), &Actor::system_admin("seed"), &policy, gr)
            .unwrap();

        // 2. RBAC: WarehouseOperator and ShopFloorOperator MUST receive 403 on NCR & gauge writes!
        for cookie in [&wh_cookie, &shop_cookie] {
            let (st_blk, blk_res) = req_json(
                &app,
                Method::POST,
                "/api/v2/tenants/qgate-org/quality/ncrs",
                cookie,
                Some(json!({
                    "company": "QG01",
                    "part_id": "PUMP-HOUSING-9",
                    "severity": "major",
                    "description": "Unauthorized NCR attempt"
                })),
            )
            .await;
            assert_eq!(st_blk, StatusCode::FORBIDDEN, "{blk_res}");
        }

        // 3. QualityInspector opens NCR (unit_cost omitted -> defaults from ItemRecord $25) for 3 EA on LOT-H9 + WO-QG-100.
        let (st_ncr, ncr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qgate-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "QG01",
                "part_id": "PUMP-HOUSING-9",
                "lot_id": "LOT-H9",
                "affected_qty": 3,
                "work_order_id": "WO-QG-100",
                "defect_code": "POROSITY-01",
                "severity": "critical",
                "description": "Casting porosity on seal face"
            })),
        )
        .await;
        assert_eq!(st_ncr, StatusCode::CREATED, "{ncr_res}");
        assert_eq!(ncr_res["data"]["quarantined_in_stock_ledger"], true);
        assert_eq!(ncr_res["data"]["work_order_quality_hold_placed"], true);
        assert!(ncr_res["data"]["gl_journal_entry_id"].as_str().is_some());
        assert_eq!(ncr_res["data"]["ncr"]["defect_codes"][0], "POROSITY-01");
        let ncr_id = ncr_res["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        // StockLedger MUST have moved 3 EA from Unrestricted -> Quarantine (7 available, 3 quarantined).
        let ledger = StockLedger::project(db.as_ref(), &co).unwrap();
        let unrestricted_qty: Decimal = ledger
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "PUMP-HOUSING-9"
                    && matches!(p.key.bucket, StockBucket::Unrestricted)
            })
            .map(|p| p.on_hand)
            .sum();
        let quarantine_qty: Decimal = ledger
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "PUMP-HOUSING-9"
                    && matches!(p.key.bucket, StockBucket::Quarantine)
            })
            .map(|p| p.on_hand)
            .sum();
        assert_eq!(unrestricted_qty, Decimal::from(7));
        assert_eq!(quarantine_qty, Decimal::from(3));

        // WorkOrder MUST be placed OnHold with wo.quality_hold_placed audit event.
        let wo_after = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-QG-100"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(wo_after.status, WorkOrderStatus::OnHold);
        let hold_events = db
            .query(&EventFilter {
                company: Some(co.clone()),
                aggregate_type: Some("wo".to_string()),
                aggregate_id: Some("WO-QG-100".to_string()),
                event_type: Some("wo.quality_hold_placed".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hold_events.len(), 1);

        // 4. Open 8D CAPA, update 8D via PATCH /8d, link Draft ECO, verify CAPA close is hard-gated!
        let (st_capa, capa_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qgate-org/quality/capas",
            &qa_cookie,
            Some(json!({
                "company": "QG01",
                "ncr_id": ncr_id,
                "root_cause": "Riser vent undersized in casting die",
                "disciplines_8d": {
                    "d1_team": "Quinn QA, Kelly Eng, Foundry Lead",
                    "d2_problem_statement": "3 of 10 housings exhibit seal-face porosity"
                },
                "corrective_actions": [{
                    "action_id": "CA-DIE-1",
                    "description": "Enlarge die riser vent via ECO",
                    "linked_eco_id": "ECO-CAPA-GATE-1"
                }]
            })),
        )
        .await;
        assert_eq!(st_capa, StatusCode::CREATED, "{capa_res}");
        let capa_id = capa_res["data"]["capa"]["capa_id"].as_str().unwrap().to_string();
        assert_eq!(
            capa_res["data"]["capa"]["disciplines_8d"]["d1_team"],
            "Quinn QA, Kelly Eng, Foundry Lead"
        );

        let (st_8d, res_8d) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/qgate-org/quality/capas/{capa_id}/8d"),
            &qa_cookie,
            Some(json!({
                "company": "QG01",
                "d4_root_cause_method": "5-Why + X-ray CT scan",
                "d5_chosen_corrective_action": "Increase vent diameter to 4.5 mm"
            })),
        )
        .await;
        assert_eq!(st_8d, StatusCode::OK, "{res_8d}");
        assert_eq!(
            res_8d["data"]["capa"]["disciplines_8d"]["d1_team"],
            "Quinn QA, Kelly Eng, Foundry Lead"
        );
        assert_eq!(
            res_8d["data"]["capa"]["disciplines_8d"]["d4_root_cause_method"],
            "5-Why + X-ray CT scan"
        );

        // Complete action CA-DIE-1.
        let (st_act, act_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qgate-org/quality/capas/{capa_id}/actions/CA-DIE-1/complete"),
            &qa_cookie,
            Some(json!({ "company": "QG01", "linked_eco_id": "ECO-CAPA-GATE-1" })),
        )
        .await;
        assert_eq!(st_act, StatusCode::OK, "{act_res}");

        // Seed ECO-CAPA-GATE-1 in Draft status.
        let mut eco = EcoRecord {
            eco_id: "ECO-CAPA-GATE-1".to_string(),
            company: co.clone(),
            part_id: PartId::new("PUMP-HOUSING-9"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Enlarge casting riser vent".to_string(),
            reason: Some("quality_defect".to_string()),
            status: "draft".to_string(),
            process_kind: None,
            before_file_id: None,
            after_file_id: None,
            affected_op_seq: None,
            held_work_orders: Vec::new(),
            stale_nc_programs: Vec::new(),
            bom_changes: Vec::new(),
            effective_date: None,
            routing_changes: Vec::new(),
            sales_order_id: None,
            customer_id: None,
            wbs_id: None,
            source_ncr_id: Some(ncr_id.clone()),
            source_capa_id: Some(capa_id.clone()),
            workflow_id: None,
            lane: None,
            priority: None,
            assignee: None,
            due_date: None,
            external_issue_key: None,
            drafted_by: Some(qa.user_id.clone()),
            rejected_reason: None,
            changes_requested_note: None,
            created_at: Some(Utc::now().to_rfc3339()),
        };
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco)).unwrap();

        // Blank verification MUST fail with 400 Bad Request.
        let (st_blank, blank_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qgate-org/quality/capas/{capa_id}/close"),
            &qa_cookie,
            Some(json!({ "company": "QG01", "effective": true })),
        )
        .await;
        assert_eq!(st_blank, StatusCode::BAD_REQUEST, "{blank_res}");

        // Valid verification MUST STILL fail with 409 Conflict while ECO-CAPA-GATE-1 is Draft!
        let (st_gate, gate_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qgate-org/quality/capas/{capa_id}/close"),
            &qa_cookie,
            Some(json!({
                "company": "QG01",
                "effective": true,
                "method": "X-ray CT audit",
                "notes": "Zero porosity in 20-piece trial lot"
            })),
        )
        .await;
        assert_eq!(st_gate, StatusCode::CONFLICT, "{gate_res}");
        assert!(
            gate_res["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("ECO-CAPA-GATE-1")
        );

        // Transition ECO-CAPA-GATE-1 to Implemented -> CAPA closure now succeeds!
        eco.status = "implemented".to_string();
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco)).unwrap();

        let (st_ok, ok_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qgate-org/quality/capas/{capa_id}/close"),
            &qa_cookie,
            Some(json!({
                "company": "QG01",
                "effective": true,
                "method": "X-ray CT audit",
                "notes": "Zero porosity in 20-piece trial lot"
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{ok_res}");
        assert_eq!(ok_res["data"]["capa"]["status"], "closed");
        assert_eq!(
            ok_res["data"]["capa"]["verification"]["verified_by"],
            "Quinn QA"
        );
        let _ = admin;
    }

    #[tokio::test]
    async fn ncr_quarantine_honesty_mrb_stock_release_and_wo_hold_clearance() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@qrel.example", "Admin", "AdminPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@qrel.example", "Quinn QA", "QaPass!2026")
            .unwrap();

        let admin_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("admin@qrel.example", "AdminPass!2026")
                .unwrap()
                .raw_token
        );
        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "qrel-org",
                "legal_name": "QRel Mfg Corp",
                "company_code": "QR01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(
                &qa.user_id,
                "qrel-org",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        let qa_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("quinn@qrel.example", "QaPass!2026")
                .unwrap()
                .raw_token
        );

        let db = state.open_tenant_for_master("qrel-org").unwrap();
        let co = CompanyCode::new("QR01");
        let plant = default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        // 1. Opening an NCR when no shelf stock exists posts no GL 1340 entry and returns not_in_stock.
        let (st_no_stk, no_stk_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qrel-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "part_id": "GHOST-PART-0",
                "affected_qty": 5,
                "unit_cost": "40.00",
                "severity": "major",
                "description": "Defect reported before goods receipt"
            })),
        )
        .await;
        assert_eq!(st_no_stk, StatusCode::CREATED, "{no_stk_res}");
        assert_eq!(no_stk_res["data"]["quarantined_in_stock_ledger"], false);
        assert_eq!(no_stk_res["data"]["quarantine_status"], "not_in_stock");
        assert!(no_stk_res["data"]["quarantine_warning"].as_str().is_some());
        assert!(no_stk_res["data"]["gl_journal_entry_id"].is_null());
        assert!(no_stk_res["data"]["journal_entry"].is_null());

        let journals_before = db
            .query(&EventFilter {
                company: Some(co.clone()),
                aggregate_type: Some("journal".to_string()),
                event_type: Some("journal.posted".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert!(journals_before.is_empty(), "{journals_before:?}");

        // 2. Seed item, 10 EA shelf stock, and InProgress WO; open NCR for 4 EA -> physical quarantine + OnHold.
        db.with_writer_tx(|tx| {
            let item = ItemRecord {
                id: PartId::new("SHAFT-42"),
                company: co.clone(),
                sku: "SHAFT-42".to_string(),
                name: "Drive Shaft".to_string(),
                description: "Alloy drive shaft".to_string(),
                kind: ItemKind::Manufactured,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(50),
                default_sell_price: Decimal::from(120),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            let _ = MasterStore::create(tx, &item)?;
            let wo = WorkOrderRecord {
                id: "WO-QR-10".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("SHAFT-42"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(10),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: None,
                routing_id: None,
                start_date: today,
                due_date: today + Duration::days(5),
                status: WorkOrderStatus::InProgress,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .unwrap();

        let policy = build_quality_ledger_policy(&db, &co, None).unwrap();
        let gr = MovementRequest::goods_receipt_po(
            co.clone(),
            plant.clone(),
            StorageLocation::new("MAIN"),
            PartId::new("SHAFT-42"),
            Qty::new(Decimal::from(10), Unit::Ea),
            Decimal::from(50),
            today,
            "PO-SHAFT-1",
        )
        .with_lot("LOT-S42");
        LedgerService::post_movement(db.as_ref(), &Actor::system_admin("seed"), &policy, gr)
            .unwrap();

        let (st_q1, q1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qrel-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "part_id": "SHAFT-42",
                "lot_id": "LOT-S42",
                "affected_qty": 4,
                "work_order_id": "WO-QR-10",
                "severity": "major",
                "description": "Minor surface chatter on journal"
            })),
        )
        .await;
        assert_eq!(st_q1, StatusCode::CREATED, "{q1_res}");
        assert_eq!(q1_res["data"]["quarantined_in_stock_ledger"], true);
        assert_eq!(q1_res["data"]["quarantine_status"], "quarantined");
        let ncr1_id = q1_res["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        // UseAsIs releases 4 EA back to Unrestricted and clears WO-QR-10 back to InProgress.
        let (st_use, use_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qrel-org/quality/ncrs/{ncr1_id}/disposition"),
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "disposition": "use_as_is",
                "rationale": "Within functional runout envelope per MRB review"
            })),
        )
        .await;
        assert_eq!(st_use, StatusCode::OK, "{use_res}");
        assert_eq!(use_res["data"]["quarantine_released"], true);
        assert_eq!(use_res["data"]["work_order_hold_released"], true);
        assert_eq!(use_res["data"]["restored_work_order_status"], "in_progress");

        let ledger_after_use = StockLedger::project(db.as_ref(), &co).unwrap();
        let unrestricted_after_use: Decimal = ledger_after_use
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "SHAFT-42"
                    && matches!(p.key.bucket, StockBucket::Unrestricted)
            })
            .map(|p| p.on_hand)
            .sum();
        let quarantine_after_use: Decimal = ledger_after_use
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "SHAFT-42"
                    && matches!(p.key.bucket, StockBucket::Quarantine)
            })
            .map(|p| p.on_hand)
            .sum();
        assert_eq!(unrestricted_after_use, Decimal::from(10));
        assert_eq!(quarantine_after_use, Decimal::ZERO);

        let wo_after_use = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-QR-10"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(wo_after_use.status, WorkOrderStatus::InProgress);

        // 3. Open two simultaneous NCRs on WO-QR-10; Scrap on first keeps WO OnHold until second clears.
        let (st_a, res_a) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qrel-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "part_id": "SHAFT-42",
                "lot_id": "LOT-S42",
                "affected_qty": 2,
                "work_order_id": "WO-QR-10",
                "severity": "critical",
                "description": "Cracked keyway on 2 shafts"
            })),
        )
        .await;
        assert_eq!(st_a, StatusCode::CREATED, "{res_a}");
        let ncr_a = res_a["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        let (st_b, res_b) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qrel-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "part_id": "SHAFT-42",
                "lot_id": "LOT-S42",
                "affected_qty": 3,
                "work_order_id": "WO-QR-10",
                "severity": "major",
                "description": "Vendor forging inclusion on 3 shafts"
            })),
        )
        .await;
        assert_eq!(st_b, StatusCode::CREATED, "{res_b}");
        let ncr_b = res_b["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        let (st_scrap, scrap_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qrel-org/quality/ncrs/{ncr_a}/disposition"),
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "disposition": "scrap",
                "rationale": "Keyway crack beyond repair"
            })),
        )
        .await;
        assert_eq!(st_scrap, StatusCode::OK, "{scrap_res}");
        assert_eq!(scrap_res["data"]["quarantine_released"], true);
        assert_eq!(scrap_res["data"]["work_order_hold_released"], false);

        let wo_still_held = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-QR-10"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(wo_still_held.status, WorkOrderStatus::OnHold);

        let (st_rtv, rtv_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/qrel-org/quality/ncrs/{ncr_b}/disposition"),
            &qa_cookie,
            Some(json!({
                "company": "QR01",
                "disposition": "return_to_vendor",
                "rationale": "Forging inclusion returned under supplier RMA",
                "vendor_rma_ref": "RMA-FORGE-88"
            })),
        )
        .await;
        assert_eq!(st_rtv, StatusCode::OK, "{rtv_res}");
        assert_eq!(rtv_res["data"]["quarantine_released"], true);
        assert_eq!(rtv_res["data"]["work_order_hold_released"], true);

        let ledger_final = StockLedger::project(db.as_ref(), &co).unwrap();
        let unrestricted_final: Decimal = ledger_final
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "SHAFT-42"
                    && matches!(p.key.bucket, StockBucket::Unrestricted)
            })
            .map(|p| p.on_hand)
            .sum();
        let quarantine_final: Decimal = ledger_final
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "SHAFT-42"
                    && matches!(p.key.bucket, StockBucket::Quarantine)
            })
            .map(|p| p.on_hand)
            .sum();
        assert_eq!(unrestricted_final, Decimal::from(5));
        assert_eq!(quarantine_final, Decimal::ZERO);

        let wo_final = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-QR-10"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(wo_final.status, WorkOrderStatus::InProgress);
        let _ = admin;
    }

    #[tokio::test]
    async fn ncr_and_capa_responses_resolve_opened_by_name_instead_of_raw_uuid() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("state"),
        );
        let admin = state
            .auth
            .register_user("admin@ncrname.example", "Alex Admin", "AdminPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@ncrname.example", "Quinn Quality", "QaPass!2026")
            .unwrap();
        let admin_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("admin@ncrname.example", "AdminPass!2026")
                .unwrap()
                .raw_token
        );
        let app = v2_router(state.clone());

        let (st_t, t_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "ncr-name-org",
                "legal_name": "NCR Name Corp",
                "company_code": "NN01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_res}");

        state
            .auth
            .grant_membership(
                &qa.user_id,
                "ncr-name-org",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        let qa_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("quinn@ncrname.example", "QaPass!2026")
                .unwrap()
                .raw_token
        );

        let (st_open, open_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ncr-name-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "NN01",
                "part_id": "VALVE-99",
                "severity": "major",
                "description": "Surface nick on flange face"
            })),
        )
        .await;
        assert_eq!(st_open, StatusCode::CREATED, "{open_res}");
        assert_eq!(open_res["data"]["ncr"]["opened_by"], qa.user_id);
        assert_eq!(open_res["data"]["ncr"]["opened_by_name"], "Quinn Quality");
        let ncr_id = open_res["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        let (st_list, list_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ncr-name-org/quality/ncrs?company=NN01",
            &qa_cookie,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        assert_eq!(list_res["data"]["ncrs"][0]["opened_by_name"], "Quinn Quality");

        let (st_disp, disp_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ncr-name-org/quality/ncrs/{ncr_id}/disposition"),
            &qa_cookie,
            Some(json!({
                "company": "NN01",
                "disposition": "use_as_is",
                "rationale": "Within engineering concession limit"
            })),
        )
        .await;
        assert_eq!(st_disp, StatusCode::OK, "{disp_res}");
        assert_eq!(disp_res["data"]["ncr"]["opened_by_name"], "Quinn Quality");

        let (st_spawn, spawn_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ncr-name-org/quality/ncrs/{ncr_id}/spawn-eco"),
            &qa_cookie,
            Some(json!({ "company": "NN01" })),
        )
        .await;
        assert_eq!(st_spawn, StatusCode::CREATED, "{spawn_res}");
        assert_eq!(spawn_res["data"]["ncr"]["opened_by_name"], "Quinn Quality");

        let (st_capa, capa_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ncr-name-org/quality/capas",
            &qa_cookie,
            Some(json!({
                "company": "NN01",
                "ncr_id": ncr_id,
                "root_cause": "Fixture clamp misalignment",
                "corrective_action": "Add dowel pin stop to fixture"
            })),
        )
        .await;
        assert_eq!(st_capa, StatusCode::CREATED, "{capa_res}");
        assert_eq!(capa_res["data"]["capa"]["opened_by_name"], "Quinn Quality");
        assert_eq!(capa_res["data"]["capa"]["owner"], qa.user_id);
        assert_eq!(capa_res["data"]["capa"]["owner_name"], "Quinn Quality");
        assert_eq!(
            capa_res["data"]["capa"]["corrective_actions"][0]["owner_name"],
            "Quinn Quality"
        );

        let unknown_uuid = "01944b5e-1111-7000-8000-000000000001";
        let (st_multi, multi_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ncr-name-org/quality/capas",
            &qa_cookie,
            Some(json!({
                "company": "NN01",
                "ncr_id": ncr_id,
                "root_cause": "Fixture wear on secondary station",
                "corrective_actions": [
                    {
                        "action_id": "CA-MEMBER",
                        "description": "Re-machine datum pin",
                        "owner": qa.user_id
                    },
                    {
                        "action_id": "CA-HUMAN",
                        "description": "Update operator checklist",
                        "owner": "Kelly Chen"
                    },
                    {
                        "action_id": "CA-UNKNOWN",
                        "description": "Audit legacy fixture logs",
                        "owner": unknown_uuid,
                        "action_type": "preventive"
                    }
                ]
            })),
        )
        .await;
        assert_eq!(st_multi, StatusCode::CREATED, "{multi_res}");
        let multi_id = multi_res["data"]["capa"]["capa_id"]
            .as_str()
            .unwrap()
            .to_string();
        let multi_actions = multi_res["data"]["capa"]["corrective_actions"]
            .as_array()
            .unwrap();
        assert_eq!(multi_actions[0]["owner_name"], "Quinn Quality");
        assert_eq!(multi_actions[1]["owner_name"], "Kelly Chen");
        assert!(multi_actions[2]["owner_name"].is_null(), "{multi_res}");
        assert!(
            multi_res["data"]["capa"]["preventive_action_items"][0]["owner_name"].is_null(),
            "{multi_res}"
        );

        let (st_capas, capas_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ncr-name-org/quality/capas?company=NN01",
            &qa_cookie,
            None,
        )
        .await;
        assert_eq!(st_capas, StatusCode::OK, "{capas_res}");
        let listed_multi = capas_res["data"]["capas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["capa_id"] == multi_id)
            .expect("listed multi-action CAPA");
        assert_eq!(listed_multi["owner_name"], "Quinn Quality");
        assert_eq!(
            listed_multi["corrective_actions"][0]["owner_name"],
            "Quinn Quality"
        );
        assert_eq!(
            listed_multi["corrective_actions"][1]["owner_name"],
            "Kelly Chen"
        );
        assert!(listed_multi["corrective_actions"][2]["owner_name"].is_null());

        let (st_done, done_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ncr-name-org/quality/capas/{multi_id}/actions/CA-MEMBER/complete"),
            &qa_cookie,
            Some(json!({ "company": "NN01" })),
        )
        .await;
        assert_eq!(st_done, StatusCode::OK, "{done_res}");
        assert_eq!(
            done_res["data"]["capa"]["corrective_actions"][0]["owner_name"],
            "Quinn Quality"
        );
        assert!(done_res["data"]["capa"]["corrective_actions"][2]["owner_name"].is_null());

        // Unknown raw UUID stays null while human display names pass through unchanged.
        assert_eq!(
            resolve_quality_actor_name(&state, None, unknown_uuid),
            None
        );
        assert_eq!(
            resolve_quality_actor_name(&state, None, "Kelly Chen"),
            Some("Kelly Chen".to_string())
        );
        let _ = admin;
    }
}

//! Tenant-scoped MES application services organized by workflow area.

pub mod execution;
pub mod external_erp;
pub mod genealogy;
pub mod oee;
pub mod qa;
pub mod stations;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, Permission};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError};
use bomcad_maintenance::service::MaintenanceServiceError;
use bomcad_ops::service::OpsServiceError;
use bomcad_ops::service::hydration::ensure_wo_in_ops;
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::TenantDb;
use bomcad_quality::service::QualityError;
use serde_json::Value;
use thiserror::Error;

use crate::MesEngine;

pub use execution::{
    ListMesExecutionsQuery, MesClockRequest, MesTransferRequest, list_executions, record_clock,
    record_transfer,
};
pub use external_erp::{
    AckOutboxRequest, ExternalComponentInput, ExternalRoutingOpInput, ListExternalOutboxQuery,
    UpsertExternalOrderRequest, ack_external_outbox, list_external_outbox, upsert_external_order,
};
pub use genealogy::{
    BindGenealogyRequest, FreezeGenealogyRequest, ListGenealogyQuery, bind_genealogy,
    freeze_genealogy, list_genealogy,
};
pub use oee::{
    GetOeeQuery, ListReasonsQuery, RecordMachineEventRequest, get_oee, list_reasons,
    record_machine_event,
};
pub use qa::{
    ListGatesQuery, RecordQaMeasureRequest, UnlockQaGateRequest, list_gates, record_qa_measure,
    unlock_qa_gate,
};
pub use stations::{
    CreateStationRequest, DispatchStationRequest, ListStationsQuery, StationSessionRequest,
    create_station, dispatch_station_work, list_stations, station_session,
};

pub const PERMS_MES_CLOCK: &[Permission] = &[Permission::ReleaseProduction];
pub const PERMS_MES_QA_MEASURE: &[Permission] = &[
    Permission::ManageQuality,
    Permission::ReleaseProduction,
    Permission::PostStock,
];
pub const PERMS_MES_QA_UNLOCK: &[Permission] = &[
    Permission::ManageQuality,
    Permission::ApproveEco,
    Permission::Admin,
];

/// Verified tenant caller context for shop-floor MES operations.
#[derive(Clone, Copy)]
pub struct MesCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> MesCaller<'a> {
    pub(crate) fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful MES service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct MesOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

/// Domain errors returned by MES service workflows.
#[derive(Debug, Error)]
pub enum MesServiceError {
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

impl From<LedgerServiceError> for MesServiceError {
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

impl From<OpsServiceError> for MesServiceError {
    fn from(err: OpsServiceError) -> Self {
        match err {
            OpsServiceError::Validation(m) => Self::Validation(m),
            OpsServiceError::NotFound(m) => Self::NotFound(m),
            OpsServiceError::Forbidden(m) => Self::Forbidden(m),
            OpsServiceError::Conflict(m) => Self::Conflict(m),
            OpsServiceError::Unprocessable { message, .. } => Self::Validation(message),
            OpsServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<MaintenanceServiceError> for MesServiceError {
    fn from(err: MaintenanceServiceError) -> Self {
        match err {
            MaintenanceServiceError::Validation(m) => Self::Validation(m),
            MaintenanceServiceError::NotFound(m) => Self::NotFound(m),
            MaintenanceServiceError::Forbidden(m) => Self::Forbidden(m),
            MaintenanceServiceError::Conflict(m) => Self::Conflict(m),
            MaintenanceServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<QualityError> for MesServiceError {
    fn from(err: QualityError) -> Self {
        match err {
            QualityError::Validation(m) | QualityError::BadRequest(m) => Self::Validation(m),
            QualityError::NotFound(m) => Self::NotFound(m),
            QualityError::Forbidden(m) => Self::Forbidden(m),
            QualityError::Conflict(m) => Self::Conflict(m),
            QualityError::Custom { message, .. } | QualityError::Internal(message) => {
                Self::Validation(message)
            }
        }
    }
}

pub type MesServiceResult<T> = Result<T, MesServiceError>;

/// Ensures a work order exists in both `OpsEngine` and `MesEngine` with its routing attached.
pub(crate) fn ensure_wo_in_ops_and_mes(
    db: &TenantDb,
    ops: &mut OpsEngine,
    mes: &mut MesEngine,
    actor: &Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
) -> MesServiceResult<WorkOrder> {
    let order = ensure_wo_in_ops(db, ops, actor, company, wo_id, op_seq_hint)?;
    let routing_opt = ops.routing(&order.routing_id).cloned();
    if mes.work_order(&order.id).is_none() {
        mes.register_work_order(db, actor, order.clone(), routing_opt)?;
    }
    Ok(order)
}

//! Tenant-scoped shop-floor operations, work-order execution, and inter-plant transfers.

pub mod execution;
pub mod hydration;
mod materials;
pub mod op_snapshots;
pub mod snapshot;
pub mod split_mto;
pub mod transfers;
pub mod work_orders;

use bomcad_erp_core::{Actor, ErpError, Permission};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError};
use serde_json::Value;
use thiserror::Error;

pub const PERMS_POST_STOCK: &[Permission] = &[Permission::PostStock];
pub const PERMS_RELEASE_PRODUCTION: &[Permission] = &[Permission::ReleaseProduction];
pub const PERMS_WO_PLAN_OR_RELEASE: &[Permission] = &[
    Permission::ReleaseProduction,
    Permission::EditPlanningParams,
];
pub const PERMS_RELEASE_MTO_WO: &[Permission] =
    &[Permission::ReleaseProduction, Permission::WriteSales];
pub const PERMS_EXPEDITE_TRANSFER: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::PostStock,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];

/// Verified tenant caller context for shop-floor and inter-plant operations.
#[derive(Clone, Copy)]
pub struct OpsCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> OpsCaller<'a> {
    pub fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful operations service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct OpsOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl OpsOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_event: Some(event),
        }
    }
}

/// Domain errors returned by operations and inter-plant transfer workflows.
#[derive(Debug, Error)]
pub enum OpsServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{message}")]
    Unprocessable {
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for OpsServiceError {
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

pub type OpsServiceResult<T> = Result<T, OpsServiceError>;

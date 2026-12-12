use thiserror::Error;

/// A single declarative constraint rule violation detected by the solver.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConstraintViolation {
    pub rule_id: String,
    pub explanation: String,
    pub characteristics: Vec<String>,
}

/// Errors returned by the BOMCAD 3D-coupled variant configurator.
#[derive(Debug, Error)]
pub enum ConfiguratorError {
    #[error("unknown characteristic '{0}' in product model '{1}'")]
    UnknownCharacteristic(String, String),

    #[error("characteristic '{characteristic}' value '{value}' is outside its domain: {reason}")]
    DomainViolation {
        characteristic: String,
        value: String,
        reason: String,
    },

    #[error("missing required characteristic(s): {}", .0.join(", "))]
    IncompleteConfiguration(Vec<String>),

    #[error("configuration violates {} constraint rule(s): {}", .0.len(), format_violations(.0))]
    ConstraintConflict(Vec<ConstraintViolation>),

    #[error("invalid expression or model definition: {0}")]
    InvalidModel(String),

    #[error("geometry build or fit verification failed: {0}")]
    GeometryError(String),

    #[error("ERP domain error: {0}")]
    Erp(#[from] bomcad_erp_core::ErpError),
}

fn format_violations(violations: &[ConstraintViolation]) -> String {
    violations
        .iter()
        .map(|v| format!("[{}] {}", v.rule_id, v.explanation))
        .collect::<Vec<_>>()
        .join("; ")
}

pub type ConfiguratorResult<T> = Result<T, ConfiguratorError>;

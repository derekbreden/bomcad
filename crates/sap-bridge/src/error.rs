use bomcad_erp_core::ErpError;
use thiserror::Error;

/// Errors produced by SAP R/3, S/4HANA, and Business One parsing, federation, and export.
#[derive(Debug, Error)]
pub enum SapBridgeError {
    #[error("ERP core error: {0}")]
    Erp(#[from] ErpError),

    #[error("CSV parse/write error: {0}")]
    Csv(#[from] csv::Error),

    #[error("JSON parse/write error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("UTF-8 encoding error: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),

    #[error("invalid SAP bridge data: {0}")]
    Validation(String),
}

pub type SapBridgeResult<T> = Result<T, SapBridgeError>;

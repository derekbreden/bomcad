//! Error and result types for enterprise wire protocol parsing, serialization, and OData v4 serving.

use bomcad_erp_core::ErpError;
use thiserror::Error;

/// Unified error type for `bomcad-wire` (ANSI X12, SAP IDoc, and S/4HANA OData v4).
#[derive(Debug, Error)]
pub enum WireError {
    #[error("X12 envelope error: {0}")]
    X12Envelope(String),

    #[error("X12 segment count mismatch for transaction '{control_number}': expected {expected}, actual {actual}")]
    X12SegmentCountMismatch {
        control_number: String,
        expected: usize,
        actual: usize,
    },

    #[error("X12 transaction count mismatch for group '{control_number}': expected {expected}, actual {actual}")]
    X12TransactionCountMismatch {
        control_number: String,
        expected: usize,
        actual: usize,
    },

    #[error("X12 group count mismatch for interchange '{control_number}': expected {expected}, actual {actual}")]
    X12GroupCountMismatch {
        control_number: String,
        expected: usize,
        actual: usize,
    },

    #[error("X12 control number mismatch in {level}: header '{header}' != trailer '{trailer}'")]
    X12ControlNumberMismatch {
        level: &'static str,
        header: String,
        trailer: String,
    },

    #[error("X12 parse error: {0}")]
    X12Parse(String),

    #[error("IDoc parse error: {0}")]
    IdocParse(String),

    #[error("IDoc serialization error: {0}")]
    IdocSerialize(String),

    #[error("OData v4 query error: {0}")]
    ODataQuery(String),

    #[error("OData v4 entity not found: {0}")]
    ODataNotFound(String),

    #[error("OData v4 validation error: {0}")]
    ODataValidation(String),

    #[error("XML error: {0}")]
    Xml(#[from] quick_xml::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ERP core error: {0}")]
    Erp(#[from] ErpError),

    #[error("decimal parse error: {0}")]
    Decimal(#[from] rust_decimal::Error),

    #[error("date/time parse error: {0}")]
    Chrono(#[from] chrono::ParseError),
}

pub type WireResult<T> = Result<T, WireError>;

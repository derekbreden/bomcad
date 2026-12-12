use thiserror::Error;

use crate::money::Currency;
use crate::uom::Dimension;

#[derive(Debug, Error)]
pub enum ErpError {
    #[error("currency mismatch: expected {expected}, got {actual}")]
    CurrencyMismatch {
        expected: Currency,
        actual: Currency,
    },

    #[error("unknown or invalid currency code: {0}")]
    InvalidCurrency(String),

    #[error("no FX rate found from {from} to {to} on or before {as_of}")]
    MissingFxRate {
        from: Currency,
        to: Currency,
        as_of: String,
    },

    #[error("unit dimension mismatch: cannot convert {from:?} to {to:?}")]
    DimensionMismatch { from: Dimension, to: Dimension },

    #[error("unknown unit of measure: {0}")]
    UnknownUnit(String),

    #[error("unauthorized: actor '{actor}' lacks permission {permission} for company '{company}'")]
    Unauthorized {
        actor: String,
        permission: String,
        company: String,
    },

    #[error("unbalanced journal entry '{entry_id}': debits ({debits}) != credits ({credits}) in {currency}")]
    UnbalancedJournal {
        entry_id: String,
        debits: String,
        credits: String,
        currency: String,
    },

    #[error("period {period} is closed for company '{company}'")]
    ClosedPeriod { company: String, period: String },

    #[error("optimistic concurrency conflict on {aggregate}: expected version {expected}, found {actual}")]
    ConcurrencyConflict {
        aggregate: String,
        expected: u64,
        actual: u64,
    },

    #[error("invalid domain input: {0}")]
    Validation(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

pub type ErpResult<T> = Result<T, ErpError>;

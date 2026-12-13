//! Native Mac Books FFI operations (`books.*`) intercepted in `bc_call`.
//!
//! Forwards strictly to the shared `bomcad_books::dispatch_json` operations backed by
//! `bomcad-finance`, `bomcad-ledger`, `bomcad-docs-pdf`, `bomcad-compliance`, and each
//! company's isolated private SQLite vault — never a parallel ledger or in-memory fallback.

use std::time::Instant;

use bomcad_erp_core::ErpError;
use serde_json::{Value, json};

pub(crate) struct Books;

impl Books {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn answer(&self, request: &str) -> Option<String> {
        if !request.contains("books.") {
            return None;
        }
        let mut parsed: Value = serde_json::from_str(request).ok()?;
        let op = parsed.get("op")?.as_str()?.to_owned();
        if !op.starts_with("books.") {
            return None;
        }
        if let Some(obj) = parsed.as_object_mut() {
            obj.remove("op");
        }

        let started = Instant::now();
        let outcome = validate_path_fields(&parsed).and_then(|()| bomcad_books::dispatch_json(&op, parsed));
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

        Some(
            match outcome {
                Ok(result) => json!({
                    "ok": true,
                    "elapsed_ms": elapsed_ms,
                    "result": result,
                }),
                Err(err) => json!({
                    "ok": false,
                    "elapsed_ms": elapsed_ms,
                    "error": {
                        "code": error_code(&err),
                        "message": err.to_string(),
                    },
                }),
            }
            .to_string(),
        )
    }
}

fn validate_path_fields(params: &Value) -> Result<(), ErpError> {
    let Some(obj) = params.as_object() else {
        return Ok(());
    };
    for key in ["vault_path", "archive_path", "dest_path", "dest_dir"] {
        if let Some(val) = obj.get(key) {
            let Some(path) = val.as_str() else {
                return Err(ErpError::Validation(format!("'{key}' must be a path string")));
            };
            if path.contains('\0') {
                return Err(ErpError::Validation(format!("'{key}' must not contain NUL bytes")));
            }
        }
    }
    Ok(())
}

fn error_code(err: &ErpError) -> &'static str {
    match err {
        ErpError::NotFound(_) => "not_found",
        ErpError::Unauthorized { .. } => "unauthorized",
        ErpError::ConcurrencyConflict { .. } | ErpError::ClosedPeriod { .. } => "conflict",
        ErpError::Validation(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::InvalidCurrency(_)
        | ErpError::MissingFxRate { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::UnbalancedJournal { .. }
        | ErpError::Serialization(_) => "bad_request",
        ErpError::Storage(_) | ErpError::Io(_) | ErpError::Sqlite(_) => "internal",
    }
}

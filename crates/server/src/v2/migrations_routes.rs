//! Wave 3 QuickBooks & SAP `LTMC` migration HTTP routes under
//! `/api/v2/tenants/{tenant}/migrations/{quickbooks,sap}`.
//!
//! Security & integrity guarantees:
//! - Fail-closed authentication via [`authenticate_for_tenant`] (completely ignores `X-Bomcad-*`).
//! - Strictly human-only (`!principal.is_agent`) with RBAC enforcement (`Permission::ManageMasterData`
//!   + `Permission::PostJournal` for QuickBooks).
//! - Never accepts host filesystem paths from HTTP callers; operates solely on request payloads
//!   and allowlisted SAP table maps.
//! - Fails closed on `commit: true` if QuickBooks Trial Balance fails tie-out or SAP LTMC pre-check
//!   is blocked (returning `422 VALIDATION_ERROR` with the full diagnostic report in `error.details`
//!   and committing 0 records).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use bomcad_books::{
    AccountRole, ActionSignOff, BooksWorkspace, Form1099Type as BooksForm1099Type,
    UpsertServiceCustomerRequest, UpsertVendorTaxProfileRequest, VendorEntityType,
    list_service_customers, list_vendor_tax_profiles, load_accounts_catalog,
    upsert_service_customer, upsert_vendor_tax_profile,
};
use bomcad_erp_core::{Currency, Permission, PlantId, accounts};
use bomcad_integrations::migrate::{
    ExpectedTrialBalance, PcMarsImportOptions, PcMarsImporter, QuickBooksFormat,
    QuickBooksImportOptions, QuickBooksImporter, SapCutoverImporter, SapCutoverOptions,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, Form1099Type as MasterForm1099Type, ListQuery, MasterStore,
    PostalAddress, VendorRecord,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{
    open_synced_books_workspace, principal_sign_off, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

const MAX_MIGRATION_B64_BYTES: usize = 64 * 1024 * 1024;
const MAX_MIGRATION_ZIP_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MIGRATION_ZIP_ENTRIES: usize = 256;

fn default_qb_format() -> String {
    "auto".to_string()
}

fn default_true() -> bool {
    true
}

/// Request body for `POST /api/v2/tenants/{tenant}/migrations/quickbooks`.
#[derive(Debug, Deserialize)]
pub struct QuickBooksMigrationBody {
    #[serde(default)]
    pub company: Option<String>,
    /// `"auto"`, `"iif"`, `"csv"`, `"qbo_json"` (`"qbo-json"`), or `"zip"` (unpacked automatically).
    #[serde(default = "default_qb_format")]
    pub format: String,
    /// Raw text payload (`.IIF`, CSV, or QBO JSON text). Also accepts `raw_content` / `content`.
    #[serde(default, alias = "raw_content", alias = "content")]
    pub payload: Option<String>,
    /// Optional base64-encoded binary payload (supports `.zip` archive unpacking -> CSV/JSON/IIF
    /// extraction as well as base64-encoded single `.iif`/`.csv`/`.json` files).
    #[serde(default)]
    pub content_base64: Option<String>,
    /// Optional original filename hint (e.g. `"GeneralLedger.csv"` or `"quickbooks-export.zip"`).
    #[serde(default)]
    pub filename: Option<String>,
    /// Optional structured JSON payload when `format` is `qbo_json`.
    #[serde(default)]
    pub payload_json: Option<Value>,
    /// Optional multi-file CSV/IIF map (`filename -> raw text`).
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// When `false` (default), returns dry-run Trial Balance tie-out preview with 0 DB mutations.
    #[serde(default)]
    pub commit: bool,
    #[serde(default)]
    pub currency: Option<String>,
    /// Optional `YYYY-MM-DD` posting date for Trial Balance CSV imports.
    #[serde(default)]
    pub as_of_date: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_debits: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_credits: Option<String>,
    #[serde(default)]
    pub expected_account_balances: BTreeMap<String, String>,
}

/// Request body for `POST /api/v2/tenants/{tenant}/migrations/pcmars`.
#[derive(Debug, Deserialize)]
pub struct PcMarsMigrationBody {
    #[serde(default)]
    pub company: Option<String>,
    /// Raw PcMars farm CSV text. Also accepts `raw_content`, `content`, `csv_text`, or `csv`.
    #[serde(
        default,
        alias = "raw_content",
        alias = "content",
        alias = "csv_text",
        alias = "csv"
    )]
    pub payload: Option<String>,
    /// Optional base64-encoded CSV payload.
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    /// When `false` (default), returns dry-run preview & `$0.00` tie-out with 0 DB mutations.
    #[serde(default)]
    pub commit: bool,
    #[serde(default)]
    pub currency: Option<String>,
    /// Optional bank/checking account offsetting single-entry PcMars rows (defaults to `"1100"`).
    #[serde(default)]
    pub default_cash_account: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_debits: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_credits: Option<String>,
    #[serde(default)]
    pub expected_account_balances: BTreeMap<String, String>,
}

/// Request body for `POST /api/v2/tenants/{tenant}/migrations/sap`.
#[derive(Debug, Deserialize)]
pub struct SapMigrationBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    /// SAP S/4HANA LTMC tables (`"MARA.csv"` / `"MARA"` -> CSV string or JSON array).
    #[serde(default, alias = "s4_tables")]
    pub tables: BTreeMap<String, Value>,
    /// Optional SAP Business One tables (`"OITM.csv"`, `"OITT.csv"`, `"ITT1.csv"`, `"OCRD.csv"`).
    #[serde(default)]
    pub b1_tables: BTreeMap<String, Value>,
    /// When `false` (default), returns dry-run pre-check & stock valuation preview with 0 DB mutations.
    #[serde(default)]
    pub commit: bool,
    #[serde(default = "default_true")]
    pub allow_warnings: bool,
    #[serde(default)]
    pub skip_blocked_entities: bool,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub as_of_date: Option<String>,
}

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/migrations/quickbooks",
            post(post_quickbooks_migration),
        )
        .route(
            "/tenants/{tenant}/migrations/pcmars",
            post(post_pcmars_migration),
        )
        .route(
            "/tenants/{tenant}/migrations/sap",
            post(post_sap_migration),
        )
}

/// `POST /api/v2/tenants/{tenant}/migrations/quickbooks`
pub async fn post_quickbooks_migration(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens cannot execute tenant migrations; submit a proposal instead",
        ));
    }

    let req: QuickBooksMigrationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::PostJournal,
            Permission::ManageMasterData,
        ],
    )?;

    let raw_fmt = req.format.trim().to_ascii_lowercase();
    let format = if raw_fmt == "zip" || raw_fmt == "archive" {
        QuickBooksFormat::Auto
    } else {
        QuickBooksFormat::from_str(&req.format).map_err(map_erp_err_v2)?
    };
    let currency = resolve_currency(&db, company.as_str(), req.currency.as_deref())?;
    let as_of_date = parse_optional_date(req.as_of_date.as_deref(), "as_of_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    let expected_tb = build_expected_tb(
        req.expected_trial_balance_debits.as_deref(),
        req.expected_trial_balance_credits.as_deref(),
        &req.expected_account_balances,
    )?;

    let opts = QuickBooksImportOptions {
        company: company.clone(),
        currency,
        format,
        commit: req.commit,
        actor_id: principal.actor.id.clone(),
        as_of_date,
        expected_tb,
    };

    let mut merged_files = req.files.clone();
    let mut decoded_single_payload: Option<String> = None;

    if let Some(ref b64_raw) = req.content_base64
        && !b64_raw.trim().is_empty()
    {
        let decoded = decode_base64_payload(b64_raw)?;
        let looks_like_zip = is_zip_bytes(&decoded)
            || raw_fmt == "zip"
            || raw_fmt == "archive"
            || req
                .filename
                .as_deref()
                .is_some_and(|n| n.trim().to_ascii_lowercase().ends_with(".zip"));
        if looks_like_zip {
            let unpacked = unpack_quickbooks_zip(&decoded)?;
            for (name, content) in unpacked {
                merged_files.insert(name, content);
            }
        } else {
            let text = bytes_to_text_lossy_latin1(&decoded);
            if let Some(fname) = req
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                merged_files.insert(fname.to_string(), text);
            } else {
                decoded_single_payload = Some(text);
            }
        }
    }

    let report = if !merged_files.is_empty() {
        if let Some(ref raw_payload) = req.payload
            && !raw_payload.trim().is_empty()
        {
            let name = req
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("payload.csv");
            merged_files
                .entry(name.to_string())
                .or_insert_with(|| raw_payload.clone());
        }
        QuickBooksImporter::import_files_map(&merged_files, &db, None, &opts)
            .map_err(map_erp_err_v2)?
    } else if let Some(ref raw_payload) = req.payload {
        if let Some(fname) = req
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut single = BTreeMap::new();
            single.insert(fname.to_string(), raw_payload.clone());
            QuickBooksImporter::import_files_map(&single, &db, None, &opts)
                .map_err(map_erp_err_v2)?
        } else {
            QuickBooksImporter::import_payload(raw_payload, &db, &opts).map_err(map_erp_err_v2)?
        }
    } else if let Some(ref decoded_payload) = decoded_single_payload {
        QuickBooksImporter::import_payload(decoded_payload, &db, &opts).map_err(map_erp_err_v2)?
    } else if let Some(ref val) = req.payload_json {
        let serialized = serde_json::to_string(val)
            .map_err(|e| ApiV2Err::validation(format!("invalid payload_json: {e}")))?;
        let mut json_opts = opts.clone();
        if json_opts.format == QuickBooksFormat::Auto {
            json_opts.format = QuickBooksFormat::QboJson;
        }
        QuickBooksImporter::import_payload(&serialized, &db, &json_opts)
            .map_err(map_erp_err_v2)?
    } else {
        return Err(ApiV2Err::validation(
            "QuickBooks migration requires 'payload' (or 'raw_content'), 'content_base64', 'payload_json', or non-empty 'files'",
        ));
    };

    if req.commit && !report.committed {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message: "QuickBooks migration failed Trial Balance tie-out; 0 records committed"
                .to_string(),
            details: serde_json::to_value(&report).unwrap_or(Value::Null),
        });
    }

    if report.committed {
        // Hydrate BooksWorkspace subledgers directly on TenantDb (zero shadow SQLite) so
        // 1099 vendor profiles, service customers, COA, and journals are immediately queryable.
        let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
        hydrate_books_subledgers_from_master(&db, &ws, &company, principal_sign_off(&principal));
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "migration.quickbooks.committed",
                "event_type": "migration.quickbooks.committed",
                "company": company.as_str(),
                "source_format": report.source_format,
                "accounts_persisted": report.accounts_persisted,
                "customers_persisted": report.customers_persisted,
                "vendors_persisted": report.vendors_persisted,
                "items_persisted": report.items_persisted,
                "journals_persisted": report.journals_persisted,
                "trial_balance_debits": report.trial_balance_debits.to_string(),
                "trial_balance_credits": report.trial_balance_credits.to_string(),
            }),
        );
    }

    ok_v2(report)
}

/// `POST /api/v2/tenants/{tenant}/migrations/pcmars`
pub async fn post_pcmars_migration(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens cannot execute tenant migrations; submit a proposal instead",
        ));
    }

    let req: PcMarsMigrationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::PostJournal,
            Permission::ManageMasterData,
        ],
    )?;

    let csv_text = if let Some(ref raw) = req.payload
        && !raw.trim().is_empty()
    {
        raw.clone()
    } else if let Some(ref b64) = req.content_base64
        && !b64.trim().is_empty()
    {
        let decoded = decode_base64_payload(b64)?;
        bytes_to_text_lossy_latin1(&decoded)
    } else {
        return Err(ApiV2Err::validation(
            "PcMars migration requires 'payload' (or 'csv_text' / 'raw_content') or 'content_base64'",
        ));
    };

    let currency = resolve_currency(&db, company.as_str(), req.currency.as_deref())?;
    let expected_tb = build_expected_tb(
        req.expected_trial_balance_debits.as_deref(),
        req.expected_trial_balance_credits.as_deref(),
        &req.expected_account_balances,
    )?;
    let default_cash_account = req
        .default_cash_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(accounts::CASH)
        .to_string();

    let opts = PcMarsImportOptions {
        company: company.clone(),
        currency,
        commit: req.commit,
        actor_id: principal.actor.id.clone(),
        default_cash_account,
        expected_tb,
    };

    let report = PcMarsImporter::import_csv(&csv_text, &db, &opts).map_err(map_erp_err_v2)?;

    if req.commit && !report.committed {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message: "PcMars CSV migration failed balance tie-out; 0 records committed".to_string(),
            details: serde_json::to_value(&report).unwrap_or(Value::Null),
        });
    }

    if report.committed {
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "migration.pcmars.committed",
                "event_type": "migration.pcmars.committed",
                "company": company.as_str(),
                "source_format": report.source_format,
                "filename": req.filename,
                "accounts_persisted": report.accounts_persisted,
                "journals_persisted": report.journals_persisted,
                "enterprises_discovered": report.enterprises_discovered,
                "trial_balance_debits": report.trial_balance_debits.to_string(),
                "trial_balance_credits": report.trial_balance_credits.to_string(),
            }),
        );
    }

    ok_v2(report)
}

/// `POST /api/v2/tenants/{tenant}/migrations/sap`
pub async fn post_sap_migration(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens cannot execute tenant migrations; submit a proposal instead",
        ));
    }

    let req: SapMigrationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant_str = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("US-01")
        .to_string();
    let plant_id = PlantId::new(&plant_str);

    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        Some(&plant_id),
        &[
            Permission::ManageFinanceMaster,
            Permission::PostJournal,
            Permission::ManageMasterData,
        ],
    )?;

    let s4_map = normalize_sap_table_map(&req.tables, "tables")?;
    let b1_map = normalize_sap_table_map(&req.b1_tables, "b1_tables")?;
    if s4_map.is_empty() && b1_map.is_empty() {
        return Err(ApiV2Err::validation(
            "SAP LTMC migration requires at least one table in 'tables' or 'b1_tables'",
        ));
    }

    let currency = resolve_currency(&db, company.as_str(), req.currency.as_deref())?;
    let as_of_date = parse_optional_date(req.as_of_date.as_deref(), "as_of_date")?;

    let opts = SapCutoverOptions {
        company: company.as_str().to_string(),
        default_plant: plant_str,
        currency,
        commit: req.commit,
        allow_warnings: req.allow_warnings,
        skip_blocked_entities: req.skip_blocked_entities,
        as_of_date,
        actor_id: principal.actor.id.clone(),
    };

    let report = SapCutoverImporter::import_tables(&s4_map, &b1_map, &db, &opts)
        .map_err(map_erp_err_v2)?;

    if req.commit && (!report.committed || report.blocked) {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message: "SAP LTMC cutover blocked by pre-check errors; 0 records committed"
                .to_string(),
            details: serde_json::to_value(&report).unwrap_or(Value::Null),
        });
    }

    if report.committed {
        state.publish_tenant_event(
            &tenant,
            json!({
                "event_type": "migration.sap.committed",
                "company": report.company.as_str(),
                "plants_discovered": report.plants_discovered,
                "imported_counts": report.imported_counts,
                "updated_counts": report.updated_counts,
                "total_stock_qty": report.total_stock_qty.to_string(),
                "total_stock_value": report.total_stock_value.to_string(),
            }),
        );
    }

    ok_v2(report)
}

fn normalize_sap_table_map(
    raw: &BTreeMap<String, Value>,
    field_name: &str,
) -> Result<BTreeMap<String, String>, ApiV2Err> {
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let text = match v {
            Value::String(s) => s.clone(),
            Value::Array(_) | Value::Object(_) => serde_json::to_string(v).map_err(|e| {
                ApiV2Err::validation(format!("invalid JSON table '{k}' in '{field_name}': {e}"))
            })?,
            _ => {
                return Err(ApiV2Err::validation(format!(
                    "SAP table '{k}' in '{field_name}' must be a CSV/JSON string or JSON array"
                )));
            }
        };
        out.insert(k.clone(), text);
    }
    Ok(out)
}

fn resolve_currency(
    db: &bomcad_platform_db::TenantDb,
    company: &str,
    requested: Option<&str>,
) -> Result<Currency, ApiV2Err> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Currency::new(raw).map_err(map_erp_err_v2);
    }
    if let Ok(Some(rec)) = db.with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, company)) {
        return Ok(rec.data.base_currency);
    }
    Ok(Currency::USD)
}

fn parse_optional_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

fn build_expected_tb(
    debits: Option<&str>,
    credits: Option<&str>,
    accounts: &BTreeMap<String, String>,
) -> Result<Option<ExpectedTrialBalance>, ApiV2Err> {
    if debits.is_none() && credits.is_none() && accounts.is_empty() {
        return Ok(None);
    }
    let total_debits = match debits.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(Decimal::from_str(s).map_err(|_| {
            ApiV2Err::validation(format!("invalid expected_trial_balance_debits '{s}'"))
        })?),
        None => None,
    };
    let total_credits = match credits.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(Decimal::from_str(s).map_err(|_| {
            ApiV2Err::validation(format!("invalid expected_trial_balance_credits '{s}'"))
        })?),
        None => None,
    };
    let mut account_net_balances = BTreeMap::new();
    for (k, v) in accounts {
        let d = Decimal::from_str(v.trim()).map_err(|_| {
            ApiV2Err::validation(format!(
                "invalid expected_account_balances['{k}'] = '{v}'"
            ))
        })?;
        account_net_balances.insert(k.clone(), d);
    }
    Ok(Some(ExpectedTrialBalance {
        total_debits,
        total_credits,
        account_net_balances,
    }))
}

fn is_zip_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && ((bytes[0] == b'P' && bytes[1] == b'K' && bytes[2] == 3 && bytes[3] == 4)
            || (bytes[0] == b'P' && bytes[1] == b'K' && bytes[2] == 5 && bytes[3] == 6))
}

/// Pure-Rust RFC 4648 standard/URL-safe base64 decoder (strips optional `data:...;base64,` prefix).
fn decode_base64_payload(input: &str) -> Result<Vec<u8>, ApiV2Err> {
    let trimmed = input.trim();
    let payload = if let Some(rest) = trimmed.strip_prefix("data:")
        && let Some((_, b64)) = rest.split_once(";base64,")
    {
        b64
    } else {
        trimmed
    };

    let filtered: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if filtered.is_empty() {
        return Err(ApiV2Err::validation("empty content_base64 payload"));
    }
    if filtered.len() % 4 != 0 {
        return Err(ApiV2Err::validation(
            "invalid content_base64 length (must be a multiple of 4)",
        ));
    }
    let estimated_bytes = (filtered.len() / 4) * 3;
    if estimated_bytes > MAX_MIGRATION_B64_BYTES {
        return Err(ApiV2Err::validation(format!(
            "content_base64 exceeds maximum allowed size ({MAX_MIGRATION_B64_BYTES} bytes)"
        )));
    }

    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };

    let mut out = Vec::with_capacity(estimated_bytes);
    for (idx, chunk) in filtered.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == filtered.len();
        let a = val(chunk[0]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(ApiV2Err::validation("malformed base64 padding"));
            }
            break;
        }
        let c = val(chunk[2]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return Err(ApiV2Err::validation("malformed base64 padding"));
            }
            break;
        }
        let d = val(chunk[3]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

fn bytes_to_text_lossy_latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// Safely unpacks a `.zip` archive of QuickBooks CSV / IIF / JSON exports with strict zip-bomb
/// and path-traversal guards.
fn unpack_quickbooks_zip(zip_bytes: &[u8]) -> Result<BTreeMap<String, String>, ApiV2Err> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| ApiV2Err::validation(format!("invalid QuickBooks ZIP archive: {e}")))?;

    if archive.len() > MAX_MIGRATION_ZIP_ENTRIES {
        return Err(ApiV2Err::validation(format!(
            "QuickBooks ZIP archive contains too many entries ({} > max {MAX_MIGRATION_ZIP_ENTRIES})",
            archive.len()
        )));
    }

    let mut extracted: BTreeMap<String, String> = BTreeMap::new();
    let mut total_uncompressed: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| ApiV2Err::validation(format!("failed reading ZIP entry #{i}: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().replace('\\', "/");
        if raw_name.starts_with("__MACOSX/")
            || raw_name.contains("/__MACOSX/")
            || raw_name.split('/').next_back().is_some_and(|b| b.starts_with("._"))
        {
            continue;
        }
        if raw_name.split('/').any(|seg| seg == "..") {
            return Err(ApiV2Err::validation(format!(
                "ZIP entry '{raw_name}' contains forbidden path traversal"
            )));
        }

        let lower = raw_name.to_ascii_lowercase();
        let supported = lower.ends_with(".csv")
            || lower.ends_with(".iif")
            || lower.ends_with(".json")
            || lower.ends_with(".txt")
            || lower.ends_with(".tsv");
        if !supported {
            continue;
        }

        let remaining = MAX_MIGRATION_ZIP_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        if remaining == 0 {
            return Err(ApiV2Err::validation(
                "QuickBooks ZIP archive exceeds maximum uncompressed size limit",
            ));
        }

        let mut buf = Vec::new();
        entry
            .take(remaining.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| {
                ApiV2Err::validation(format!("failed decompressing ZIP entry '{raw_name}': {e}"))
            })?;
        if buf.len() as u64 > remaining {
            return Err(ApiV2Err::validation(
                "QuickBooks ZIP archive exceeds maximum uncompressed size limit",
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(buf.len() as u64);

        let clean_key = raw_name
            .trim_start_matches('/')
            .split('/')
            .next_back()
            .filter(|s| !s.is_empty())
            .unwrap_or(&raw_name)
            .to_string();
        let text = bytes_to_text_lossy_latin1(&buf);
        if !text.trim().is_empty() {
            extracted.insert(clean_key, text);
        }
    }

    if extracted.is_empty() {
        return Err(ApiV2Err::validation(
            "QuickBooks ZIP archive contained no readable .csv, .iif, or .json files",
        ));
    }

    Ok(extracted)
}

fn format_postal_address(addr: &PostalAddress) -> Option<String> {
    let parts: Vec<&str> = [
        addr.street.trim(),
        addr.city.trim(),
        addr.state.trim(),
        addr.postal_code.trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn map_vendor_entity_type(raw: Option<&str>) -> VendorEntityType {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "individual" => VendorEntityType::Individual,
        "sole_prop" | "sole_proprietor" => VendorEntityType::SoleProp,
        "partnership" => VendorEntityType::Partnership,
        "s_corp" | "scorp" => VendorEntityType::SCorp,
        "c_corp" | "ccorp" | "corp" | "corporation" => VendorEntityType::CCorp,
        _ => VendorEntityType::Llc,
    }
}

/// Idempotently hydrates Books subledgers (`books_vendor_tax_profile` and `books_service_customer`)
/// from newly committed `MasterStore` entities on the unified `TenantDb`-backed `BooksWorkspace`.
fn hydrate_books_subledgers_from_master(
    db: &bomcad_platform_db::TenantDb,
    ws: &BooksWorkspace,
    company: &bomcad_erp_core::CompanyCode,
    sign_off: ActionSignOff,
) {
    let query = ListQuery {
        company: Some(company.as_str().to_string()),
        include_archived: false,
        limit: Some(1_000),
        ..Default::default()
    };
    let Ok((vendors, customers)) = db.with_reader(|conn| {
        let v = MasterStore::list::<VendorRecord>(conn, &query)?.items;
        let c = MasterStore::list::<CustomerRecord>(conn, &query)?.items;
        Ok((v, c))
    }) else {
        return;
    };

    if !vendors.is_empty() {
        let existing_vids: BTreeSet<String> = list_vendor_tax_profiles(ws)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.vendor_id)
            .collect();
        for stored in vendors {
            let v = stored.data;
            let vid = v.id.as_str().trim();
            if vid.is_empty() || v.name.trim().is_empty() || existing_vids.contains(vid) {
                continue;
            }
            let form_1099_type = match v.form_1099_type {
                MasterForm1099Type::MiscRent => BooksForm1099Type::MiscRent,
                MasterForm1099Type::Nec | MasterForm1099Type::None => BooksForm1099Type::Nec,
            };
            let tin = v.tax_id_tin.clone().unwrap_or_default();
            let _ = upsert_vendor_tax_profile(
                ws,
                UpsertVendorTaxProfileRequest {
                    vendor_id: vid.to_string(),
                    legal_name: v.name.clone(),
                    tin_or_ein: tin.clone(),
                    entity_type: map_vendor_entity_type(v.legal_entity_type.as_deref()),
                    track_1099: v.track_1099,
                    form_1099_type,
                    is_attorney_or_medical: false,
                    address: v.address.as_ref().and_then(format_postal_address),
                    w9_on_file: !tin.trim().is_empty(),
                    sign_off: sign_off.clone(),
                },
            );
        }
    }

    if !customers.is_empty() {
        let existing_cids: BTreeSet<String> = list_service_customers(ws)
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.customer_id)
            .collect();
        let default_rev_acct = load_accounts_catalog(ws)
            .ok()
            .and_then(|cat| {
                if cat.values().any(|a| a.code.as_str() == "4000" && a.active) {
                    Some("4000".to_string())
                } else {
                    cat.values()
                        .find(|a| a.active && a.role == AccountRole::Revenue)
                        .map(|a| a.code.as_str().to_string())
                }
            })
            .unwrap_or_else(|| "4000".to_string());

        for stored in customers {
            let c = stored.data;
            let cid = c.id.as_str().trim();
            if cid.is_empty() || c.name.trim().is_empty() || existing_cids.contains(cid) {
                continue;
            }
            let _ = upsert_service_customer(
                ws,
                UpsertServiceCustomerRequest {
                    customer_id: cid.to_string(),
                    name: c.name.clone(),
                    email: c.email.clone(),
                    phone: c.phone.clone(),
                    sms_opt_in: c.sms_opt_in,
                    payment_terms_days: c.payment_terms_days,
                    tax_exempt: c.tax_exempt,
                    exemption_cert_no: c.exemption_cert_no.clone(),
                    default_revenue_account: default_rev_acct.clone(),
                    default_tax_zone: c
                        .shipping_address
                        .as_ref()
                        .or(c.billing_address.as_ref())
                        .map(|a| a.state.trim().to_ascii_uppercase())
                        .filter(|s| !s.is_empty()),
                    properties: Vec::new(),
                    active: true,
                    sign_off: sign_off.clone(),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, header};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn call_json(
        app: &Router,
        method: Method,
        uri: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        (status, parsed)
    }

    #[tokio::test]
    async fn migration_routes_enforce_auth_human_only_and_commit_quickbooks_and_sap() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        // Create tenant `voss-farms` as local owner.
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            Some(&owner_tok),
            Some(&json!({
                "slug": "voss-farms",
                "company_code": "VOSS",
                "legal_name": "Voss Family Farms LLC",
                "business_profile": "ag_farm"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Mint an agent bearer token for `voss-farms`.
        let (st, tok_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            Some(&owner_tok),
            Some(&json!({
                "tenant_slug": "voss-farms",
                "label": "migration-agent",
                "is_agent": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let agent_tok = tok_resp["data"]["token"].as_str().unwrap().to_string();

        // 1. Anonymous requests fail closed with 401.
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/quickbooks",
            None,
            Some(&json!({ "format": "iif", "payload": "", "commit": false })),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/sap",
            None,
            Some(&json!({ "tables": {}, "commit": false })),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 2. Agent bearer tokens are strictly rejected with 403 FORBIDDEN.
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/quickbooks",
            Some(&agent_tok),
            Some(&json!({ "format": "iif", "payload": "x", "commit": false })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/sap",
            Some(&agent_tok),
            Some(&json!({ "tables": {}, "commit": false })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // 3. Unbalanced QuickBooks IIF with commit=true fails closed (422) with 0 records committed.
        let unbalanced_iif = "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
            ACCNT\tChecking\tBANK\t1100\n\
            ACCNT\tGrain Sales\tINC\t4010\n\
            !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !ENDTRNS\n\
            TRNS\t1\tDEPOSIT\t04/10/2026\tChecking\t500.00\tD-1\tBad\n\
            SPL\t2\tDEPOSIT\t04/10/2026\tGrain Sales\t-400.00\tD-1\tOff by 100\n\
            ENDTRNS\n";
        let (st, err_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/quickbooks",
            Some(&owner_tok),
            Some(&json!({
                "company": "VOSS",
                "format": "iif",
                "payload": unbalanced_iif,
                "commit": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err_resp["error"]["details"]["balanced"], false);
        assert_eq!(err_resp["error"]["details"]["committed"], false);

        // 4. Balanced QuickBooks IIF commit succeeds (200) and immediately populates /finance/trial-balance!
        let balanced_iif = "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
            ACCNT\tAg Checking\tBANK\t1100\n\
            ACCNT\tGrain Sales\tINC\t4010\n\
            !CUST\tNAME\tREFNUM\tEMAIL\n\
            CUST\tAmes Elevator Co-op\t10\tscale@ames.example\n\
            !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !ENDTRNS\n\
            TRNS\t1\tDEPOSIT\t04/10/2026\tAg Checking\t12500.00\tDEP-1\tCorn sale\n\
            SPL\t2\tDEPOSIT\t04/10/2026\tGrain Sales\t-12500.00\tDEP-1\tCorn sale\n\
            ENDTRNS\n";
        let (st, ok_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/quickbooks",
            Some(&owner_tok),
            Some(&json!({
                "company": "VOSS",
                "format": "iif",
                "payload": balanced_iif,
                "commit": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "resp={ok_resp}");
        assert_eq!(ok_resp["data"]["balanced"], true);
        assert_eq!(ok_resp["data"]["committed"], true);
        assert_eq!(ok_resp["data"]["journals_persisted"], 1);
        assert_eq!(ok_resp["data"]["customers_persisted"], 1);

        let (st, tb_resp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/voss-farms/finance/trial-balance?company=VOSS&as_of=2026-12-31",
            Some(&owner_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "tb={tb_resp}");
        assert_eq!(tb_resp["data"]["total_debits"], "12500.00");
        assert_eq!(tb_resp["data"]["total_credits"], "12500.00");
        assert_eq!(tb_resp["data"]["is_balanced"], true);

        // 5. SAP LTMC cutover via HTTP tables map (dry-run then commit -> live MasterStore).
        let sap_body = json!({
            "company": "VOSS",
            "plant": "US-01",
            "tables": {
                "MARA.csv": "MATNR,MTART,MEINS,MAKTX\nAUGER-100,FERT,EA,10in Grain Auger\n",
                "MARC.csv": "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,PLIFZ,EISBE,BESKZ\nAUGER-100,US-01,PD,M01,10,EX,10,2,E\n",
                "MBEW.csv": "MATNR,BWKEY,VPRSV,STPRS,VERPR,PEINH,WAERS\nAUGER-100,US-01,S,1850.00,1850.00,1,USD\n",
                "KNA1.csv": "KUNNR,NAME1,LAND1,ORT01,ZTERM\nCUST-IA-01,Story County Co-op,US,Nevada,NT30\n",
                "MARD.csv": "MATNR,WERKS,LGORT,LABST,INSME,SPEME\nAUGER-100,US-01,FG01,4,0,0\n"
            },
            "commit": true
        });
        let (st, sap_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/voss-farms/migrations/sap",
            Some(&owner_tok),
            Some(&sap_body),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "sap={sap_resp}");
        assert_eq!(sap_resp["data"]["committed"], true);
        assert_eq!(sap_resp["data"]["imported_counts"]["items"], 1);
        assert_eq!(sap_resp["data"]["imported_counts"]["customers"], 1);
        assert_eq!(sap_resp["data"]["imported_counts"]["stock_positions"], 1);
        assert_eq!(
            Decimal::from_str(
                sap_resp["data"]["total_stock_value"]
                    .as_str()
                    .expect("total_stock_value str")
            )
            .expect("decimal"),
            Decimal::from(7400)
        );

        // Verify live MasterStore item & customer via GET /api/v2/tenants/voss-farms/master/{items,customers}/...
        let (st, item_resp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/voss-farms/master/items/AUGER-100",
            Some(&owner_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "item={item_resp}");
        assert_eq!(item_resp["data"]["data"]["sku"], "AUGER-100");

        let (st, cust_resp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/voss-farms/master/customers/CUST-IA-01",
            Some(&owner_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "cust={cust_resp}");
        assert_eq!(cust_resp["data"]["data"]["name"], "Story County Co-op");
    }

    fn encode_b64_for_test(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[tokio::test]
    async fn quickbooks_migration_unpacks_content_base64_zip_and_hydrates_books_subledgers() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;

        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            Some(&owner_tok),
            Some(&json!({
                "slug": "qb-zip-co",
                "company_code": "QBZ1",
                "legal_name": "QB Zip Farm LLC",
                "business_profile": "ag_farm"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Build a real .zip containing QuickBooks IIF + Customers + Vendors.
        let iif = "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
            ACCNT\tChecking\tBANK\t1100\n\
            ACCNT\tCrop Sales\tINC\t4010\n\
            !CUST\tNAME\tREFNUM\tEMAIL\n\
            CUST\tHeartland Grain Co\tC1\tgrain@heartland.example\n\
            !VEND\tNAME\tREFNUM\t1099\tTAXID\n\
            VEND\tPrairie Custom Harvest\tV1\tY\t47-9876543\n\
            !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
            !ENDTRNS\n\
            TRNS\t1\tDEPOSIT\t05/12/2026\tChecking\t8400.00\tDEP-84\tSoybean settlement\n\
            SPL\t2\tDEPOSIT\t05/12/2026\tCrop Sales\t-8400.00\tDEP-84\tSoybean settlement\n\
            ENDTRNS\n";

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut cursor);
            z.start_file("export.iif", SimpleFileOptions::default())
                .unwrap();
            z.write_all(iif.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let zip_b64 = encode_b64_for_test(&cursor.into_inner());

        // Dry-run first with format="zip" and content_base64
        let (st_dry, dry_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qb-zip-co/migrations/quickbooks",
            Some(&owner_tok),
            Some(&json!({
                "company": "QBZ1",
                "format": "zip",
                "filename": "qb-export.zip",
                "content_base64": zip_b64,
                "commit": false
            })),
        )
        .await;
        assert_eq!(st_dry, StatusCode::OK, "dry={dry_resp}");
        assert_eq!(dry_resp["data"]["balanced"], true);
        assert_eq!(dry_resp["data"]["committed"], false);

        // Commit -> populates MasterStore + TenantDb + Books subledgers (zero shadow server.sqlite!)
        let (st_ok, ok_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qb-zip-co/migrations/quickbooks",
            Some(&owner_tok),
            Some(&json!({
                "company": "QBZ1",
                "format": "zip",
                "filename": "qb-export.zip",
                "content_base64": zip_b64,
                "commit": true
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "commit={ok_resp}");
        assert_eq!(ok_resp["data"]["committed"], true);
        assert_eq!(ok_resp["data"]["journals_persisted"], 1);

        let (st_vend, vend_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qb-zip-co/books/op/books.vendors.tax_profile.list",
            Some(&owner_tok),
            Some(&json!({ "company": "QBZ1" })),
        )
        .await;
        assert_eq!(st_vend, StatusCode::OK, "vend={vend_resp}");
        assert!(
            !vend_resp["data"].as_array().unwrap().is_empty(),
            "Books vendor tax profiles must be hydrated on commit"
        );

        let (st_cust, cust_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/qb-zip-co/books/op/books.service.customers.list",
            Some(&owner_tok),
            Some(&json!({ "company": "QBZ1" })),
        )
        .await;
        assert_eq!(st_cust, StatusCode::OK, "cust={cust_resp}");
        assert!(
            !cust_resp["data"].as_array().unwrap().is_empty(),
            "Books service customers must be hydrated on commit"
        );

        // Confirm zero shadow server.sqlite was created under books_vaults/!
        let tenant_dir = state.tenants.tenant_dir("qb-zip-co").unwrap();
        assert!(
            !tenant_dir.join("books_vaults").exists(),
            "unified TenantDb BooksWorkspace must NEVER create shadow books_vaults/"
        );
    }
}

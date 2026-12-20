use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use bomcad_books::{
    AccountRole, ActionSignOff, BooksWorkspace, Form1099Type as BooksForm1099Type,
    UpsertServiceCustomerRequest, UpsertVendorTaxProfileRequest, VendorEntityType,
    list_service_customers, list_vendor_tax_profiles, load_accounts_catalog,
    upsert_service_customer, upsert_vendor_tax_profile,
};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, Permission, PlantId, Role, accounts,
};
use bomcad_master::{
    BusinessProfile, CompanyRecord, CustomerRecord, Form1099Type as MasterForm1099Type, ListQuery,
    MasterStore, PostalAddress, VendorRecord, has_master_schema,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;

use crate::migrate::pcmars::{PcMarsImportOptions, PcMarsImportReport, PcMarsImporter};
use crate::migrate::quickbooks::{
    ExpectedTrialBalance, MigrationTieOutReport, QuickBooksFormat, QuickBooksImportOptions,
    QuickBooksImporter,
};
use crate::migrate::sap_cutover::{SapCutoverImporter, SapCutoverOptions, SapCutoverReport};

const MAX_MIGRATION_B64_BYTES: usize = 64 * 1024 * 1024;
const MAX_MIGRATION_ZIP_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MIGRATION_ZIP_ENTRIES: usize = 256;

/// Permissions required to run tenant data migrations.
pub const MIGRATION_WRITE_PERMS: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
    Permission::ManageMasterData,
];

/// Domain error returned by [`MigrationEngine`] operations.
#[derive(Debug, Error)]
pub enum MigrationError {
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Validation(String),
    #[error("{message}")]
    TieOutFailed { message: String, report: Value },
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type MigrationResult<T> = Result<T, MigrationError>;

fn default_qb_format() -> String {
    "auto".to_string()
}

fn default_true() -> bool {
    true
}

/// Request payload for QuickBooks (`.IIF`, CSV, QBO JSON, or `.zip`) migration.
#[derive(Debug, Deserialize)]
pub struct QuickBooksMigrationRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default = "default_qb_format")]
    pub format: String,
    #[serde(default, alias = "raw_content", alias = "content")]
    pub payload: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub payload_json: Option<Value>,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub commit: bool,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub as_of_date: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_debits: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_credits: Option<String>,
    #[serde(default)]
    pub expected_account_balances: BTreeMap<String, String>,
}

/// Request payload for PcMars farm CSV migration.
#[derive(Debug, Deserialize)]
pub struct PcMarsMigrationRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(
        default,
        alias = "raw_content",
        alias = "content",
        alias = "csv_text",
        alias = "csv"
    )]
    pub payload: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub commit: bool,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub default_cash_account: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_debits: Option<String>,
    #[serde(default)]
    pub expected_trial_balance_credits: Option<String>,
    #[serde(default)]
    pub expected_account_balances: BTreeMap<String, String>,
}

/// Request payload for SAP S/4HANA LTMC and SAP Business One cutover migration.
#[derive(Debug, Deserialize)]
pub struct SapMigrationRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "s4_tables")]
    pub tables: BTreeMap<String, Value>,
    #[serde(default)]
    pub b1_tables: BTreeMap<String, Value>,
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

/// Stateless tenant migration engine backed by [`TenantDb`].
pub struct MigrationEngine;

impl MigrationEngine {
    pub fn run_quickbooks(
        db: &Arc<TenantDb>,
        actor: &Actor,
        attachments_dir: &Path,
        req: &QuickBooksMigrationRequest,
    ) -> MigrationResult<MigrationTieOutReport> {
        ensure_human_actor(actor)?;
        let company = resolve_company_code(db, actor, req.company.as_deref())?;
        Authorizer::check_any(actor, MIGRATION_WRITE_PERMS, &company, None)?;

        let raw_fmt = req.format.trim().to_ascii_lowercase();
        let format = if raw_fmt == "zip" || raw_fmt == "archive" {
            QuickBooksFormat::Auto
        } else {
            QuickBooksFormat::from_str(&req.format)?
        };
        let currency = resolve_currency(db, company.as_str(), req.currency.as_deref())?;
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
            actor_id: actor.id.clone(),
            as_of_date,
            expected_tb,
            ..Default::default()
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
                for (name, content) in unpack_quickbooks_zip(&decoded)? {
                    merged_files.insert(name, content);
                }
            } else {
                let text = bytes_to_text_lossy_latin1(&decoded);
                if let Some(fname) = trim_opt(req.filename.as_deref()) {
                    merged_files.insert(fname, text);
                } else {
                    decoded_single_payload = Some(text);
                }
            }
        }

        let report = if !merged_files.is_empty() {
            if let Some(ref raw_payload) = req.payload
                && !raw_payload.trim().is_empty()
            {
                let name = trim_opt(req.filename.as_deref()).unwrap_or_else(|| "payload.csv".into());
                merged_files
                    .entry(name)
                    .or_insert_with(|| raw_payload.clone());
            }
            QuickBooksImporter::import_files_map(&merged_files, db, &opts)?
        } else if let Some(ref raw_payload) = req.payload {
            if let Some(fname) = trim_opt(req.filename.as_deref()) {
                let mut single = BTreeMap::new();
                single.insert(fname, raw_payload.clone());
                QuickBooksImporter::import_files_map(&single, db, &opts)?
            } else {
                QuickBooksImporter::import_payload(raw_payload, db, &opts)?
            }
        } else if let Some(ref decoded_payload) = decoded_single_payload {
            QuickBooksImporter::import_payload(decoded_payload, db, &opts)?
        } else if let Some(ref val) = req.payload_json {
            let serialized = serde_json::to_string(val)
                .map_err(|e| MigrationError::Validation(format!("invalid payload_json: {e}")))?;
            let mut json_opts = opts.clone();
            if json_opts.format == QuickBooksFormat::Auto {
                json_opts.format = QuickBooksFormat::QboJson;
            }
            QuickBooksImporter::import_payload(&serialized, db, &json_opts)?
        } else {
            return Err(MigrationError::Validation(
                "QuickBooks migration requires 'payload', 'content_base64', 'payload_json', or non-empty 'files'".into(),
            ));
        };

        if req.commit && !report.committed {
            return Err(MigrationError::TieOutFailed {
                message: "QuickBooks migration failed Trial Balance tie-out; 0 records committed"
                    .into(),
                report: serde_json::to_value(&report).unwrap_or(Value::Null),
            });
        }

        if report.committed {
            let tenant_profile = resolve_business_profile(db, company.as_str());
            let ws = BooksWorkspace::open_on_tenant_db(
                Arc::clone(db),
                company.clone(),
                attachments_dir.to_path_buf(),
                tenant_profile,
            )?;
            hydrate_books_subledgers_from_master(db, &ws, &company, actor_sign_off(actor));
        }

        Ok(report)
    }

    pub fn run_pcmars(
        db: &TenantDb,
        actor: &Actor,
        req: &PcMarsMigrationRequest,
    ) -> MigrationResult<PcMarsImportReport> {
        ensure_human_actor(actor)?;
        let company = resolve_company_code(db, actor, req.company.as_deref())?;
        Authorizer::check_any(actor, MIGRATION_WRITE_PERMS, &company, None)?;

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
            return Err(MigrationError::Validation(
                "PcMars migration requires 'payload' or 'content_base64'".into(),
            ));
        };

        let currency = resolve_currency(db, company.as_str(), req.currency.as_deref())?;
        let expected_tb = build_expected_tb(
            req.expected_trial_balance_debits.as_deref(),
            req.expected_trial_balance_credits.as_deref(),
            &req.expected_account_balances,
        )?;
        let default_cash_account = trim_opt(req.default_cash_account.as_deref())
            .unwrap_or_else(|| accounts::CASH.to_string());

        let opts = PcMarsImportOptions {
            company,
            currency,
            commit: req.commit,
            actor_id: actor.id.clone(),
            default_cash_account,
            expected_tb,
        };

        let report = PcMarsImporter::import_csv(&csv_text, db, &opts)?;
        if req.commit && !report.committed {
            return Err(MigrationError::TieOutFailed {
                message: "PcMars CSV migration failed balance tie-out; 0 records committed".into(),
                report: serde_json::to_value(&report).unwrap_or(Value::Null),
            });
        }
        Ok(report)
    }

    pub fn run_sap(
        db: &TenantDb,
        actor: &Actor,
        req: &SapMigrationRequest,
    ) -> MigrationResult<SapCutoverReport> {
        ensure_human_actor(actor)?;
        let company = resolve_company_code(db, actor, req.company.as_deref())?;
        let plant_str = trim_opt(req.plant.as_deref()).unwrap_or_else(|| "US-01".to_string());
        let plant_id = PlantId::new(&plant_str);
        Authorizer::check_any(actor, MIGRATION_WRITE_PERMS, &company, Some(&plant_id))?;

        let s4_map = normalize_sap_table_map(&req.tables, "tables")?;
        let b1_map = normalize_sap_table_map(&req.b1_tables, "b1_tables")?;
        if s4_map.is_empty() && b1_map.is_empty() {
            return Err(MigrationError::Validation(
                "SAP LTMC migration requires at least one table in 'tables' or 'b1_tables'".into(),
            ));
        }

        let currency = resolve_currency(db, company.as_str(), req.currency.as_deref())?;
        let as_of_date = parse_optional_date(req.as_of_date.as_deref(), "as_of_date")?;

        let opts = SapCutoverOptions {
            company: company.as_str().to_string(),
            default_plant: plant_str,
            currency,
            commit: req.commit,
            allow_warnings: req.allow_warnings,
            skip_blocked_entities: req.skip_blocked_entities,
            as_of_date,
            actor_id: actor.id.clone(),
        };

        let report = SapCutoverImporter::import_tables(&s4_map, &b1_map, db, &opts)?;
        if req.commit && (!report.committed || report.blocked) {
            return Err(MigrationError::TieOutFailed {
                message: "SAP LTMC cutover blocked by pre-check errors; 0 records committed".into(),
                report: serde_json::to_value(&report).unwrap_or(Value::Null),
            });
        }
        Ok(report)
    }
}

fn trim_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn ensure_human_actor(actor: &Actor) -> MigrationResult<()> {
    if !actor.roles.is_empty() && actor.roles.iter().all(|r| *r == Role::Agent) {
        return Err(MigrationError::Forbidden(
            "agent tokens cannot execute tenant migrations; submit a proposal instead".into(),
        ));
    }
    Ok(())
}

fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> MigrationResult<CompanyCode> {
    if let Some(co) = trim_opt(requested) {
        return Ok(CompanyCode::new(co));
    }
    if actor.allowed_companies.len() == 1 {
        return Ok(actor.allowed_companies[0].clone());
    }
    if let Ok(known) = db.known_companies()
        && let Some(first) = known.into_iter().find(|c| actor.can_access_scope(c, None))
    {
        return Ok(first);
    }
    let from_master: Option<CompanyCode> = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        let page = MasterStore::list::<CompanyRecord>(conn, &ListQuery::default())?;
        Ok(page
            .items
            .into_iter()
            .map(|c| c.data.company_code)
            .find(|c| actor.can_access_scope(c, None)))
    })?;
    Ok(from_master.unwrap_or_else(|| CompanyCode::new("US01")))
}

fn normalize_sap_table_map(
    raw: &BTreeMap<String, Value>,
    field_name: &str,
) -> MigrationResult<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let text = match v {
            Value::String(s) => s.clone(),
            Value::Array(_) | Value::Object(_) => serde_json::to_string(v).map_err(|e| {
                MigrationError::Validation(format!(
                    "invalid JSON table '{k}' in '{field_name}': {e}"
                ))
            })?,
            _ => {
                return Err(MigrationError::Validation(format!(
                    "SAP table '{k}' in '{field_name}' must be a CSV/JSON string or JSON array"
                )));
            }
        };
        out.insert(k.clone(), text);
    }
    Ok(out)
}

fn resolve_currency(
    db: &TenantDb,
    company: &str,
    requested: Option<&str>,
) -> MigrationResult<Currency> {
    if let Some(raw) = trim_opt(requested) {
        return Ok(Currency::new(&raw)?);
    }
    if let Ok(Some(rec)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<CompanyRecord>(conn, company)
    }) {
        return Ok(rec.data.base_currency);
    }
    Ok(Currency::USD)
}

fn resolve_business_profile(db: &TenantDb, company: &str) -> Option<BusinessProfile> {
    let from_company = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<CompanyRecord>(conn, company)?.map(|s| s.data.business_profile))
        })
        .ok()
        .flatten();
    from_company.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    })
}

fn parse_optional_date(raw: Option<&str>, field: &str) -> MigrationResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                MigrationError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

fn build_expected_tb(
    debits: Option<&str>,
    credits: Option<&str>,
    accounts_map: &BTreeMap<String, String>,
) -> MigrationResult<Option<ExpectedTrialBalance>> {
    if debits.is_none() && credits.is_none() && accounts_map.is_empty() {
        return Ok(None);
    }
    let total_debits = match trim_opt(debits) {
        Some(s) => Some(Decimal::from_str(&s).map_err(|_| {
            MigrationError::Validation(format!("invalid expected_trial_balance_debits '{s}'"))
        })?),
        None => None,
    };
    let total_credits = match trim_opt(credits) {
        Some(s) => Some(Decimal::from_str(&s).map_err(|_| {
            MigrationError::Validation(format!("invalid expected_trial_balance_credits '{s}'"))
        })?),
        None => None,
    };
    let mut account_net_balances = BTreeMap::new();
    for (k, v) in accounts_map {
        let d = Decimal::from_str(v.trim()).map_err(|_| {
            MigrationError::Validation(format!(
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

fn decode_base64_payload(input: &str) -> MigrationResult<Vec<u8>> {
    let trimmed = input.trim();
    let payload = if let Some(rest) = trimmed.strip_prefix("data:")
        && let Some((_, b64)) = rest.split_once(";base64,")
    {
        b64
    } else {
        trimmed
    };
    let compact: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Err(MigrationError::Validation(
            "empty content_base64 payload".into(),
        ));
    }
    let estimated = (compact.len() / 4) * 3;
    if estimated > MAX_MIGRATION_B64_BYTES {
        return Err(MigrationError::Validation(format!(
            "content_base64 exceeds maximum allowed size ({MAX_MIGRATION_B64_BYTES} bytes)"
        )));
    }
    STANDARD
        .decode(&compact)
        .or_else(|_| URL_SAFE.decode(&compact))
        .map_err(|e| MigrationError::Validation(format!("invalid content_base64 payload: {e}")))
}

fn bytes_to_text_lossy_latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

fn unpack_quickbooks_zip(zip_bytes: &[u8]) -> MigrationResult<BTreeMap<String, String>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| MigrationError::Validation(format!("invalid QuickBooks ZIP archive: {e}")))?;

    if archive.len() > MAX_MIGRATION_ZIP_ENTRIES {
        return Err(MigrationError::Validation(format!(
            "QuickBooks ZIP archive contains too many entries ({} > max {MAX_MIGRATION_ZIP_ENTRIES})",
            archive.len()
        )));
    }

    let mut extracted: BTreeMap<String, String> = BTreeMap::new();
    let mut total_uncompressed: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            MigrationError::Validation(format!("failed reading ZIP entry #{i}: {e}"))
        })?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().replace('\\', "/");
        if raw_name.starts_with("__MACOSX/")
            || raw_name.contains("/__MACOSX/")
            || raw_name
                .split('/')
                .next_back()
                .is_some_and(|b| b.starts_with("._"))
        {
            continue;
        }
        if raw_name.split('/').any(|seg| seg == "..") {
            return Err(MigrationError::Validation(format!(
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
            return Err(MigrationError::Validation(
                "QuickBooks ZIP archive exceeds maximum uncompressed size limit".into(),
            ));
        }

        let mut buf = Vec::new();
        entry
            .take(remaining.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| {
                MigrationError::Validation(format!("failed decompressing ZIP entry '{raw_name}': {e}"))
            })?;
        if buf.len() as u64 > remaining {
            return Err(MigrationError::Validation(
                "QuickBooks ZIP archive exceeds maximum uncompressed size limit".into(),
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
        return Err(MigrationError::Validation(
            "QuickBooks ZIP archive contained no readable .csv, .iif, or .json files".into(),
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
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "individual" => VendorEntityType::Individual,
        "sole_prop" | "sole_proprietor" => VendorEntityType::SoleProp,
        "partnership" => VendorEntityType::Partnership,
        "s_corp" | "scorp" => VendorEntityType::SCorp,
        "c_corp" | "ccorp" | "corp" | "corporation" => VendorEntityType::CCorp,
        _ => VendorEntityType::Llc,
    }
}

fn actor_sign_off(actor: &Actor) -> ActionSignOff {
    let role_str = if actor.roles.is_empty() || actor.roles.iter().all(|r| *r == Role::Agent) {
        "agent"
    } else if actor.roles.contains(&Role::Admin) {
        "admin"
    } else if actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else {
        "user"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(actor.id.clone()),
        display_name: Some(actor.display_name.clone()),
        role: Some(role_str.to_string()),
    }
}

fn hydrate_books_subledgers_from_master(
    db: &TenantDb,
    ws: &BooksWorkspace,
    company: &CompanyCode,
    sign_off: ActionSignOff,
) {
    let query = ListQuery {
        company: Some(company.as_str().to_string()),
        include_archived: false,
        limit: Some(1_000),
        ..Default::default()
    };
    let Ok((vendors, customers)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok((Vec::new(), Vec::new()));
        }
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
                    billing_address: c.billing_address.clone(),
                    properties: Vec::new(),
                    active: true,
                    sign_off: sign_off.clone(),
                },
            );
        }
    }
}

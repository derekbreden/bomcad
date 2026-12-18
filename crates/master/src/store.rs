use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, CompanyCode, ErpError, ErpResult, PartId, Revision, Unit, WbsId,
};
use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params, params_from_iter};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::coa_templates::{
    MasterAccount, UpsertAccountInput, account_type_from_str, account_type_to_str,
    coa_template_for_profile,
};
use crate::schema::ensure_master_schema;
use crate::types::{
    BusinessProfile, EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord, EntityKind,
    ForecastPirRecord, MasterEntity, QuotaArrangementRecord, SourceListRecord,
    StockTransferOrderRecord,
};

const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 1_000;

/// Strongly-typed envelope returned by [`MasterStore`] carrying optimistic-locking metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEntity<T> {
    pub entity_kind: EntityKind,
    pub id: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub version: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub data: T,
}

/// Filter and pagination options for [`MasterStore::list`] and [`MasterStore::list_raw`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    /// Exact status filter (e.g. `"active"`, `"archived"`, `"draft"`).
    /// When `None` and `include_archived` is `false`, archived records are excluded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Case-insensitive substring query against the indexed `search_text` column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// Maximum items to return (defaults to 50, capped at 1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Row offset for pagination.
    #[serde(default)]
    pub offset: usize,
}

/// Paginated list result returned by [`MasterStore::list`] and [`MasterStore::list_raw`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPage<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub limit: usize,
    pub offset: usize,
}

struct RawAccountRow {
    code: String,
    company: String,
    name: String,
    account_type: String,
    parent_code: Option<String>,
    role: Option<String>,
    tax_line_hint: Option<String>,
    is_control: i64,
    is_active: i64,
    updated_at: String,
}

struct RawEntityRow {
    entity_kind: String,
    id: String,
    company: String,
    code: Option<String>,
    name: String,
    status: String,
    parent_id: Option<String>,
    payload_json: String,
    version: i64,
    created_at: String,
    updated_at: String,
}

fn format_utc(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_utc(s: &str) -> ErpResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ErpError::Storage(format!("invalid RFC3339 timestamp '{s}': {e}")))
}

fn decode_account_row(raw: RawAccountRow) -> ErpResult<MasterAccount> {
    Ok(MasterAccount {
        code: AccountCode::new(raw.code),
        company: CompanyCode::new(raw.company),
        name: raw.name,
        account_type: account_type_from_str(&raw.account_type)?,
        parent_code: raw.parent_code.map(AccountCode::new),
        role: raw.role,
        tax_line_hint: raw.tax_line_hint,
        is_control: raw.is_control != 0,
        is_active: raw.is_active != 0,
        updated_at: parse_utc(&raw.updated_at)?,
    })
}

fn decode_entity_row<T: DeserializeOwned>(raw: RawEntityRow) -> ErpResult<StoredEntity<T>> {
    let entity_kind: EntityKind = raw.entity_kind.parse()?;
    let version = u64::try_from(raw.version)
        .map_err(|_| ErpError::Storage(format!("negative entity version {}", raw.version)))?;
    let data: T = serde_json::from_str(&raw.payload_json)?;
    Ok(StoredEntity {
        entity_kind,
        id: raw.id,
        company: CompanyCode::new(raw.company),
        code: raw.code,
        name: raw.name,
        status: raw.status,
        parent_id: raw.parent_id,
        version,
        created_at: parse_utc(&raw.created_at)?,
        updated_at: parse_utc(&raw.updated_at)?,
        data,
    })
}

fn map_raw_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawAccountRow> {
    Ok(RawAccountRow {
        code: row.get(0)?,
        company: row.get(1)?,
        name: row.get(2)?,
        account_type: row.get(3)?,
        parent_code: row.get(4)?,
        role: row.get(5)?,
        tax_line_hint: row.get(6)?,
        is_control: row.get(7)?,
        is_active: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn map_raw_entity(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawEntityRow> {
    Ok(RawEntityRow {
        entity_kind: row.get(0)?,
        id: row.get(1)?,
        company: row.get(2)?,
        code: row.get(3)?,
        name: row.get(4)?,
        status: row.get(5)?,
        parent_id: row.get(6)?,
        payload_json: row.get(7)?,
        version: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn build_search_text<T: MasterEntity>(entity: &T) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_norm = |s: &str| {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_lowercase());
        }
    };
    push_norm(entity.entity_id());
    push_norm(entity.company_code());
    if let Some(code) = entity.entity_code() {
        push_norm(code);
    }
    push_norm(entity.display_name());
    if let Some(parent) = entity.parent_id() {
        push_norm(parent);
    }
    for token in entity.search_tokens() {
        push_norm(&token);
    }
    parts.join(" ")
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

fn validate_entity_fields<T: MasterEntity>(entity: &T) -> ErpResult<()> {
    if entity.entity_id().trim().is_empty() {
        return Err(ErpError::Validation(format!(
            "{} id must not be empty",
            T::KIND
        )));
    }
    if entity.company_code().trim().is_empty() {
        return Err(ErpError::Validation(format!(
            "{} '{}' company must not be empty",
            T::KIND,
            entity.entity_id()
        )));
    }
    if entity.display_name().trim().is_empty() {
        return Err(ErpError::Validation(format!(
            "{} '{}' name must not be empty",
            T::KIND,
            entity.entity_id()
        )));
    }
    entity.validate_fields()
}

fn expected_version_i64(kind: EntityKind, id: &str, expected_version: u64) -> ErpResult<i64> {
    i64::try_from(expected_version).map_err(|_| {
        ErpError::Validation(format!(
            "invalid expected_version {expected_version} for {kind}:{id}"
        ))
    })
}

fn infer_restored_status(payload_json: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(payload_json) {
        if let Some(status) = val.get("status").and_then(serde_json::Value::as_str) {
            let trimmed = status.trim();
            if !trimmed.is_empty() && trimmed != "archived" {
                return trimmed.to_string();
            }
        }
        if val.get("active").and_then(serde_json::Value::as_bool) == Some(false) {
            return "inactive".to_string();
        }
    }
    "active".to_string()
}

fn with_savepoint<T, F>(conn: &Connection, name: &str, f: F) -> ErpResult<T>
where
    F: FnOnce() -> ErpResult<T>,
{
    conn.execute_batch(&format!("SAVEPOINT {name}"))?;
    match f() {
        Ok(val) => {
            conn.execute_batch(&format!("RELEASE SAVEPOINT {name}"))?;
            Ok(val)
        }
        Err(err) => {
            let _ = conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name};"
            ));
            Err(err)
        }
    }
}

/// Stateless transactional CRUD store operating on any tenant SQLite WAL `&rusqlite::Connection`.
pub struct MasterStore;

impl MasterStore {
    /// Creates all `master_*` tables and secondary indexes idempotently.
    pub fn init_schema(conn: &Connection) -> ErpResult<()> {
        ensure_master_schema(conn)
    }

    // ========================================================================
    // Chart of Accounts
    // ========================================================================

    /// Idempotently seeds the curated Chart of Accounts template for `profile` into `master_accounts`.
    /// Existing user customizations (renames, deactivations, custom `parent_code` nesting) are preserved.
    pub fn seed_coa_for_profile(
        conn: &Connection,
        company: &str,
        profile: BusinessProfile,
    ) -> ErpResult<Vec<MasterAccount>> {
        let company = company.trim();
        if company.is_empty() {
            return Err(ErpError::Validation(
                "company code must not be empty when seeding COA".into(),
            ));
        }
        let template = coa_template_for_profile(profile);
        let now_str = format_utc(Utc::now());

        with_savepoint(conn, "sp_master_seed_coa", || {
            let mut stmt = conn.prepare(
                "INSERT OR IGNORE INTO master_accounts (
                    code, company, name, account_type, parent_code, role, tax_line_hint,
                    is_control, is_active, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)",
            )?;
            for row in &template {
                stmt.execute(params![
                    row.code,
                    company,
                    row.name,
                    account_type_to_str(row.account_type),
                    row.parent_code,
                    row.role,
                    row.tax_line_hint,
                    if row.is_control { 1_i64 } else { 0_i64 },
                    &now_str,
                ])?;
            }
            Ok(())
        })?;

        Self::list_accounts(conn, company, true)
    }

    /// Lists accounts for `company` ordered by account code.
    pub fn list_accounts(
        conn: &Connection,
        company: &str,
        include_inactive: bool,
    ) -> ErpResult<Vec<MasterAccount>> {
        let sql = if include_inactive {
            "SELECT code, company, name, account_type, parent_code, role, tax_line_hint,
                    is_control, is_active, updated_at
             FROM master_accounts
             WHERE company = ?1
             ORDER BY code ASC"
        } else {
            "SELECT code, company, name, account_type, parent_code, role, tax_line_hint,
                    is_control, is_active, updated_at
             FROM master_accounts
             WHERE company = ?1 AND is_active = 1
             ORDER BY code ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![company.trim()], map_raw_account)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(decode_account_row(row?)?);
        }
        Ok(out)
    }

    /// Fetches a single account by `(company, code)`.
    pub fn get_account(
        conn: &Connection,
        company: &str,
        code: &str,
    ) -> ErpResult<Option<MasterAccount>> {
        let raw = conn
            .query_row(
                "SELECT code, company, name, account_type, parent_code, role, tax_line_hint,
                        is_control, is_active, updated_at
                 FROM master_accounts
                 WHERE company = ?1 AND code = ?2",
                params![company.trim(), code.trim()],
                map_raw_account,
            )
            .optional()?;
        raw.map(decode_account_row).transpose()
    }

    /// Creates, renames, re-nests, or updates a Chart-of-Accounts entry while enforcing
    /// acyclic `parent_code` hierarchy within the company.
    pub fn upsert_account(
        conn: &Connection,
        input: &UpsertAccountInput,
    ) -> ErpResult<MasterAccount> {
        let code = input.code.as_str().trim();
        let company = input.company.as_str().trim();
        let name = input.name.trim();
        if code.is_empty() {
            return Err(ErpError::Validation("account code must not be empty".into()));
        }
        if company.is_empty() {
            return Err(ErpError::Validation(
                "account company must not be empty".into(),
            ));
        }
        if name.is_empty() {
            return Err(ErpError::Validation("account name must not be empty".into()));
        }

        let parent_code = input
            .parent_code
            .as_ref()
            .map(|p| p.as_str().trim())
            .filter(|p| !p.is_empty());

        if let Some(parent) = parent_code {
            if parent == code {
                return Err(ErpError::Validation(format!(
                    "account '{code}' cannot be its own parent_code"
                )));
            }
            let mut cursor = Some(parent.to_string());
            let mut visited = BTreeSet::new();
            visited.insert(code.to_string());
            while let Some(curr) = cursor {
                if !visited.insert(curr.clone()) {
                    return Err(ErpError::Validation(format!(
                        "setting parent_code '{parent}' on account '{code}' creates a cycle"
                    )));
                }
                let next_parent: Option<Option<String>> = conn
                    .query_row(
                        "SELECT parent_code FROM master_accounts WHERE company = ?1 AND code = ?2",
                        params![company, &curr],
                        |row| row.get(0),
                    )
                    .optional()?;
                match next_parent {
                    None => {
                        return Err(ErpError::Validation(format!(
                            "parent_code '{curr}' does not exist in company '{company}'"
                        )));
                    }
                    Some(Some(p)) => {
                        if p == code {
                            return Err(ErpError::Validation(format!(
                                "setting parent_code '{parent}' on account '{code}' creates a cycle"
                            )));
                        }
                        cursor = Some(p);
                    }
                    Some(None) => {
                        cursor = None;
                    }
                }
            }
        }

        let now = Utc::now();
        let now_str = format_utc(now);
        conn.execute(
            "INSERT INTO master_accounts (
                code, company, name, account_type, parent_code, role, tax_line_hint,
                is_control, is_active, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(company, code) DO UPDATE SET
                name = excluded.name,
                account_type = excluded.account_type,
                parent_code = excluded.parent_code,
                role = excluded.role,
                tax_line_hint = excluded.tax_line_hint,
                is_control = excluded.is_control,
                is_active = excluded.is_active,
                updated_at = excluded.updated_at",
            params![
                code,
                company,
                name,
                account_type_to_str(input.account_type),
                parent_code,
                input.role.as_deref(),
                input.tax_line_hint.as_deref(),
                if input.is_control { 1_i64 } else { 0_i64 },
                if input.is_active { 1_i64 } else { 0_i64 },
                &now_str,
            ],
        )?;

        Ok(MasterAccount {
            code: AccountCode::new(code),
            company: CompanyCode::new(company),
            name: name.to_string(),
            account_type: input.account_type,
            parent_code: parent_code.map(AccountCode::new),
            role: input.role.clone(),
            tax_line_hint: input.tax_line_hint.clone(),
            is_control: input.is_control,
            is_active: input.is_active,
            updated_at: now,
        })
    }

    /// Deactivates a Chart-of-Accounts entry.
    ///
    /// Rule: ONLY control accounts with a non-zero `current_balance` resist deactivation.
    /// Every unused (zero-balance) control account and every non-control account can be deactivated.
    pub fn deactivate_account(
        conn: &Connection,
        company: &str,
        code: &str,
        current_balance: Decimal,
    ) -> ErpResult<MasterAccount> {
        let mut acct = Self::get_account(conn, company, code)?.ok_or_else(|| {
            ErpError::NotFound(format!(
                "account '{}' in company '{}'",
                code.trim(),
                company.trim()
            ))
        })?;

        if acct.is_control && !current_balance.is_zero() {
            return Err(ErpError::Validation(format!(
                "cannot deactivate control account '{}' ({}) while balance is non-zero ({})",
                acct.code.as_str(),
                acct.name,
                current_balance
            )));
        }

        let now = Utc::now();
        let now_str = format_utc(now);
        conn.execute(
            "UPDATE master_accounts
             SET is_active = 0, updated_at = ?1
             WHERE company = ?2 AND code = ?3",
            params![&now_str, acct.company.as_str(), acct.code.as_str()],
        )?;
        acct.is_active = false;
        acct.updated_at = now;
        Ok(acct)
    }

    /// Reactivates a previously deactivated Chart-of-Accounts entry.
    pub fn reactivate_account(
        conn: &Connection,
        company: &str,
        code: &str,
    ) -> ErpResult<MasterAccount> {
        let mut acct = Self::get_account(conn, company, code)?.ok_or_else(|| {
            ErpError::NotFound(format!(
                "account '{}' in company '{}'",
                code.trim(),
                company.trim()
            ))
        })?;
        let now = Utc::now();
        let now_str = format_utc(now);
        conn.execute(
            "UPDATE master_accounts
             SET is_active = 1, updated_at = ?1
             WHERE company = ?2 AND code = ?3",
            params![&now_str, acct.company.as_str(), acct.code.as_str()],
        )?;
        acct.is_active = true;
        acct.updated_at = now;
        Ok(acct)
    }

    // ========================================================================
    // Auto-Numbering Sequences
    // ========================================================================

    /// Atomically allocates the next formatted document number for the current UTC year
    /// (e.g. `"PO-2026-0001"`).
    pub fn next_number(conn: &Connection, company: &str, prefix: &str) -> ErpResult<String> {
        Self::next_number_for_year(conn, company, prefix, Utc::now().year())
    }

    /// Atomically allocates the next formatted document number for an explicit fiscal/calendar `year`
    /// (e.g. `"PO-2026-0001"`). Sequences are isolated per `(company, prefix, year)`.
    pub fn next_number_for_year(
        conn: &Connection,
        company: &str,
        prefix: &str,
        year: i32,
    ) -> ErpResult<String> {
        let company = company.trim();
        let prefix = prefix.trim().to_ascii_uppercase();
        if company.is_empty() {
            return Err(ErpError::Validation(
                "company code must not be empty for next_number".into(),
            ));
        }
        if prefix.is_empty() {
            return Err(ErpError::Validation(
                "document prefix must not be empty for next_number".into(),
            ));
        }

        let seq_key = format!("{company}:{prefix}:{year}");
        let issued = with_savepoint(conn, "sp_master_next_seq", || {
            conn.execute(
                "INSERT INTO master_sequences (seq_key, next_val)
                 VALUES (?1, 2)
                 ON CONFLICT(seq_key) DO UPDATE SET next_val = next_val + 1",
                params![&seq_key],
            )?;
            let next_val: i64 = conn.query_row(
                "SELECT next_val FROM master_sequences WHERE seq_key = ?1",
                params![&seq_key],
                |row| row.get(0),
            )?;
            Ok(next_val - 1)
        })?;

        Ok(format!("{prefix}-{year}-{issued:04}"))
    }

    // ========================================================================
    // Generic Typed CRUD across ALL 21 Core Entities
    // ========================================================================

    /// Creates a new entity record at `version = 1`. Fails with [`ErpError::Validation`] if the ID already exists.
    pub fn create<T: MasterEntity>(conn: &Connection, entity: &T) -> ErpResult<StoredEntity<T>> {
        validate_entity_fields(entity)?;
        let kind = T::KIND;
        let id = entity.entity_id().trim();
        let company = entity.company_code().trim();
        let code = entity.entity_code().map(str::trim).filter(|s| !s.is_empty());
        let name = entity.display_name().trim();
        let status = entity.status_str().trim();
        let parent_id = entity.parent_id().map(str::trim).filter(|s| !s.is_empty());
        let search_text = build_search_text(entity);
        let payload_json = serde_json::to_string(entity)?;
        let now = Utc::now();
        let now_str = format_utc(now);

        let res = conn.execute(
            "INSERT INTO master_entities (
                entity_kind, id, company, code, name, status, parent_id,
                search_text, payload_json, version, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11)",
            params![
                kind.as_str(),
                id,
                company,
                code,
                name,
                status,
                parent_id,
                &search_text,
                &payload_json,
                &now_str,
                &now_str,
            ],
        );

        match res {
            Ok(_) => Ok(StoredEntity {
                entity_kind: kind,
                id: id.to_string(),
                company: CompanyCode::new(company),
                code: code.map(ToOwned::to_owned),
                name: name.to_string(),
                status: status.to_string(),
                parent_id: parent_id.map(ToOwned::to_owned),
                version: 1,
                created_at: now,
                updated_at: now,
                data: entity.clone(),
            }),
            Err(rusqlite::Error::SqliteFailure(ffi_err, _))
                if ffi_err.code == ErrorCode::ConstraintViolation =>
            {
                Err(ErpError::Validation(format!(
                    "{kind} '{id}' already exists"
                )))
            }
            Err(err) => Err(ErpError::Sqlite(err)),
        }
    }

    /// Fetches a strongly-typed entity by primary ID.
    pub fn get<T: MasterEntity>(
        conn: &Connection,
        id: &str,
    ) -> ErpResult<Option<StoredEntity<T>>> {
        let raw = conn
            .query_row(
                "SELECT entity_kind, id, company, code, name, status, parent_id,
                        payload_json, version, created_at, updated_at
                 FROM master_entities
                 WHERE entity_kind = ?1 AND id = ?2",
                params![T::KIND.as_str(), id.trim()],
                map_raw_entity,
            )
            .optional()?;
        raw.map(decode_entity_row).transpose()
    }

    /// Fetches a strongly-typed entity by indexed `(company, code)` lookup (e.g. SKU, customer code, work center code).
    pub fn get_by_code<T: MasterEntity>(
        conn: &Connection,
        company: &str,
        code: &str,
    ) -> ErpResult<Option<StoredEntity<T>>> {
        let raw = conn
            .query_row(
                "SELECT entity_kind, id, company, code, name, status, parent_id,
                        payload_json, version, created_at, updated_at
                 FROM master_entities
                 WHERE entity_kind = ?1 AND company = ?2 AND code = ?3
                 LIMIT 1",
                params![T::KIND.as_str(), company.trim(), code.trim()],
                map_raw_entity,
            )
            .optional()?;
        raw.map(decode_entity_row).transpose()
    }

    /// Updates an existing entity with compare-and-swap optimistic concurrency control (`expected_version`).
    /// Increments `version` by 1 on success, or returns [`ErpError::ConcurrencyConflict`] on version mismatch.
    pub fn update<T: MasterEntity>(
        conn: &Connection,
        entity: &T,
        expected_version: u64,
    ) -> ErpResult<StoredEntity<T>> {
        validate_entity_fields(entity)?;
        let kind = T::KIND;
        let id = entity.entity_id().trim();
        let expected_i64 = expected_version_i64(kind, id, expected_version)?;
        let company = entity.company_code().trim();
        let code = entity.entity_code().map(str::trim).filter(|s| !s.is_empty());
        let name = entity.display_name().trim();
        let status = entity.status_str().trim();
        let parent_id = entity.parent_id().map(str::trim).filter(|s| !s.is_empty());
        let search_text = build_search_text(entity);
        let payload_json = serde_json::to_string(entity)?;
        let now = Utc::now();
        let now_str = format_utc(now);

        let changed = conn.execute(
            "UPDATE master_entities
             SET company = ?1,
                 code = ?2,
                 name = ?3,
                 status = ?4,
                 parent_id = ?5,
                 search_text = ?6,
                 payload_json = ?7,
                 version = version + 1,
                 updated_at = ?8
             WHERE entity_kind = ?9 AND id = ?10 AND version = ?11 AND status != 'archived'",
            params![
                company,
                code,
                name,
                status,
                parent_id,
                &search_text,
                &payload_json,
                &now_str,
                kind.as_str(),
                id,
                expected_i64,
            ],
        )?;

        if changed == 0 {
            let existing: Option<(i64, String)> = conn
                .query_row(
                    "SELECT version, status FROM master_entities
                     WHERE entity_kind = ?1 AND id = ?2",
                    params![kind.as_str(), id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            return match existing {
                None => Err(ErpError::NotFound(format!("{kind}:{id}"))),
                Some((actual_i64, _)) if actual_i64 != expected_i64 => {
                    let actual = u64::try_from(actual_i64).unwrap_or(0);
                    Err(ErpError::ConcurrencyConflict {
                        aggregate: format!("{kind}:{id}"),
                        expected: expected_version,
                        actual,
                    })
                }
                Some((_, current_status)) if current_status == "archived" => {
                    Err(ErpError::Validation(format!(
                        "{kind}:{id} is archived; call restore() before updating"
                    )))
                }
                Some(_) => Err(ErpError::Storage(format!(
                    "failed to update {kind}:{id} at version {expected_version}"
                ))),
            };
        }

        let (created_at_str, new_version_i64): (String, i64) = conn.query_row(
            "SELECT created_at, version FROM master_entities WHERE entity_kind = ?1 AND id = ?2",
            params![kind.as_str(), id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let new_version = u64::try_from(new_version_i64)
            .map_err(|_| ErpError::Storage(format!("negative entity version {new_version_i64}")))?;

        Ok(StoredEntity {
            entity_kind: kind,
            id: id.to_string(),
            company: CompanyCode::new(company),
            code: code.map(ToOwned::to_owned),
            name: name.to_string(),
            status: status.to_string(),
            parent_id: parent_id.map(ToOwned::to_owned),
            version: new_version,
            created_at: parse_utc(&created_at_str)?,
            updated_at: now,
            data: entity.clone(),
        })
    }

    /// Soft-archives an entity with OCC version checking and returns its new version.
    pub fn archive(
        conn: &Connection,
        kind: EntityKind,
        id: &str,
        expected_version: u64,
    ) -> ErpResult<u64> {
        let id = id.trim();
        let expected_i64 = expected_version_i64(kind, id, expected_version)?;
        let now_str = format_utc(Utc::now());

        let changed = conn.execute(
            "UPDATE master_entities
             SET status = 'archived',
                 version = version + 1,
                 updated_at = ?1
             WHERE entity_kind = ?2 AND id = ?3 AND version = ?4",
            params![&now_str, kind.as_str(), id, expected_i64],
        )?;

        if changed == 0 {
            let actual_opt: Option<i64> = conn
                .query_row(
                    "SELECT version FROM master_entities WHERE entity_kind = ?1 AND id = ?2",
                    params![kind.as_str(), id],
                    |row| row.get(0),
                )
                .optional()?;
            return match actual_opt {
                None => Err(ErpError::NotFound(format!("{kind}:{id}"))),
                Some(actual_i64) => Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("{kind}:{id}"),
                    expected: expected_version,
                    actual: u64::try_from(actual_i64).unwrap_or(0),
                }),
            };
        }

        Ok(expected_version + 1)
    }

    /// Restores an archived entity back to its underlying status (or `"active"`) with OCC version checking,
    /// returning the new version.
    pub fn restore(
        conn: &Connection,
        kind: EntityKind,
        id: &str,
        expected_version: u64,
    ) -> ErpResult<u64> {
        let id = id.trim();
        let expected_i64 = expected_version_i64(kind, id, expected_version)?;

        let existing: Option<(i64, String)> = conn
            .query_row(
                "SELECT version, payload_json FROM master_entities
                 WHERE entity_kind = ?1 AND id = ?2",
                params![kind.as_str(), id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let (actual_i64, payload_json) = match existing {
            None => return Err(ErpError::NotFound(format!("{kind}:{id}"))),
            Some(row) => row,
        };
        if actual_i64 != expected_i64 {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("{kind}:{id}"),
                expected: expected_version,
                actual: u64::try_from(actual_i64).unwrap_or(0),
            });
        }

        let restored_status = infer_restored_status(&payload_json);
        let now_str = format_utc(Utc::now());
        let changed = conn.execute(
            "UPDATE master_entities
             SET status = ?1,
                 version = version + 1,
                 updated_at = ?2
             WHERE entity_kind = ?3 AND id = ?4 AND version = ?5",
            params![&restored_status, &now_str, kind.as_str(), id, expected_i64],
        )?;

        if changed == 0 {
            let actual_now: Option<i64> = conn
                .query_row(
                    "SELECT version FROM master_entities WHERE entity_kind = ?1 AND id = ?2",
                    params![kind.as_str(), id],
                    |row| row.get(0),
                )
                .optional()?;
            return match actual_now {
                None => Err(ErpError::NotFound(format!("{kind}:{id}"))),
                Some(v) => Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("{kind}:{id}"),
                    expected: expected_version,
                    actual: u64::try_from(v).unwrap_or(0),
                }),
            };
        }

        Ok(expected_version + 1)
    }

    /// Queries strongly-typed entities with indexed filtering (`company`, `status`, `parent_id`, `code`, `search`)
    /// and deterministic pagination (`limit`, `offset`).
    pub fn list<T: MasterEntity>(
        conn: &Connection,
        query: &ListQuery,
    ) -> ErpResult<ListPage<StoredEntity<T>>> {
        Self::list_internal(conn, T::KIND, query)
    }

    /// Dynamically fetches any entity kind as untyped JSON for generic admin / REST inspection.
    pub fn get_raw(
        conn: &Connection,
        kind: EntityKind,
        id: &str,
    ) -> ErpResult<Option<StoredEntity<serde_json::Value>>> {
        let raw = conn
            .query_row(
                "SELECT entity_kind, id, company, code, name, status, parent_id,
                        payload_json, version, created_at, updated_at
                 FROM master_entities
                 WHERE entity_kind = ?1 AND id = ?2",
                params![kind.as_str(), id.trim()],
                map_raw_entity,
            )
            .optional()?;
        raw.map(decode_entity_row).transpose()
    }

    /// Dynamically lists any entity kind as untyped JSON with full filtering and pagination.
    pub fn list_raw(
        conn: &Connection,
        kind: EntityKind,
        query: &ListQuery,
    ) -> ErpResult<ListPage<StoredEntity<serde_json::Value>>> {
        Self::list_internal(conn, kind, query)
    }

    /// Returns record counts grouped by [`EntityKind`], optionally scoped to a single company.
    pub fn count_by_kind(
        conn: &Connection,
        company: Option<&str>,
        include_archived: bool,
    ) -> ErpResult<BTreeMap<EntityKind, u64>> {
        let mut sql = String::from("SELECT entity_kind, COUNT(*) FROM master_entities WHERE 1 = 1");
        let mut vals: Vec<SqlValue> = Vec::new();
        if let Some(c) = company.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND company = ?");
            vals.push(SqlValue::Text(c.to_string()));
        }
        if !include_archived {
            sql.push_str(" AND status != 'archived'");
        }
        sql.push_str(" GROUP BY entity_kind");

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(vals), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let (kind_str, count_i64) = row?;
            let kind: EntityKind = kind_str.parse()?;
            counts.insert(kind, u64::try_from(count_i64).unwrap_or(0));
        }
        Ok(counts)
    }

    fn list_internal<T: DeserializeOwned>(
        conn: &Connection,
        kind: EntityKind,
        query: &ListQuery,
    ) -> ErpResult<ListPage<StoredEntity<T>>> {
        let limit = query
            .limit
            .unwrap_or(DEFAULT_PAGE_LIMIT)
            .min(MAX_PAGE_LIMIT);
        let offset = query.offset;

        let mut where_sql = String::from("WHERE entity_kind = ?");
        let mut vals: Vec<SqlValue> = vec![SqlValue::Text(kind.as_str().to_string())];

        if let Some(company) = query
            .company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_sql.push_str(" AND company = ?");
            vals.push(SqlValue::Text(company.to_string()));
        }

        if let Some(status) = query
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_sql.push_str(" AND status = ?");
            vals.push(SqlValue::Text(status.to_string()));
        } else if !query.include_archived {
            where_sql.push_str(" AND status != 'archived'");
        }

        if let Some(code) = query
            .code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_sql.push_str(" AND code = ?");
            vals.push(SqlValue::Text(code.to_string()));
        }

        if let Some(parent_id) = query
            .parent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_sql.push_str(" AND parent_id = ?");
            vals.push(SqlValue::Text(parent_id.to_string()));
        }

        if let Some(search) = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let escaped = escape_like(&search.to_lowercase());
            where_sql.push_str(" AND search_text LIKE ? ESCAPE '\\'");
            vals.push(SqlValue::Text(format!("%{escaped}%")));
        }

        let count_sql = format!("SELECT COUNT(*) FROM master_entities {where_sql}");
        let total_i64: i64 =
            conn.query_row(&count_sql, params_from_iter(vals.clone()), |row| row.get(0))?;
        let total = u64::try_from(total_i64).unwrap_or(0);

        let page_sql = format!(
            "SELECT entity_kind, id, company, code, name, status, parent_id,
                    payload_json, version, created_at, updated_at
             FROM master_entities
             {where_sql}
             ORDER BY updated_at DESC, id ASC
             LIMIT ? OFFSET ?"
        );
        vals.push(SqlValue::Integer(limit as i64));
        vals.push(SqlValue::Integer(offset as i64));

        let mut stmt = conn.prepare(&page_sql)?;
        let rows = stmt.query_map(params_from_iter(vals), map_raw_entity)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(decode_entity_row(row?)?);
        }

        Ok(ListPage {
            items,
            total,
            limit,
            offset,
        })
    }

    // ========================================================================
    // Companion Tables (Migration v2: STO, ECO, PIR, Source List, Quota)
    // ========================================================================

    /// Ensures the v2 companion tables exist on standalone connections that did not run
    /// `bomcad_platform_db::run_migrations`.
    pub fn ensure_companion_schema(conn: &Connection) -> ErpResult<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS proj_stos (
                sto_id TEXT PRIMARY KEY, company TEXT NOT NULL, supplying_plant TEXT NOT NULL,
                receiving_plant TEXT NOT NULL, part_id TEXT NOT NULL, qty_ordered_str TEXT NOT NULL,
                qty_in_transit_str TEXT NOT NULL, qty_received_str TEXT NOT NULL, due_date TEXT,
                status TEXT NOT NULL, segment TEXT, payload_json TEXT NOT NULL,
                updated_seq INTEGER NOT NULL DEFAULT 0, updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS proj_ecos (
                eco_id TEXT PRIMARY KEY, company TEXT NOT NULL, part_id TEXT NOT NULL,
                from_rev TEXT NOT NULL, to_rev TEXT NOT NULL, title TEXT NOT NULL,
                status TEXT NOT NULL, process_kind TEXT, before_file_id TEXT, after_file_id TEXT,
                payload_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS mrp_pirs (
                pir_id TEXT PRIMARY KEY, company TEXT NOT NULL, plant TEXT NOT NULL,
                part_id TEXT NOT NULL, period_date TEXT NOT NULL, qty_str TEXT NOT NULL,
                consumed_qty_str TEXT NOT NULL DEFAULT '0', consumption_mode TEXT NOT NULL DEFAULT 'backward_forward',
                bwd_days INTEGER NOT NULL DEFAULT 30, fwd_days INTEGER NOT NULL DEFAULT 30,
                version TEXT NOT NULL DEFAULT '00', active INTEGER NOT NULL DEFAULT 1,
                payload_json TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS mrp_source_lists (
                id TEXT PRIMARY KEY, company TEXT NOT NULL, plant TEXT NOT NULL, part_id TEXT NOT NULL,
                vendor_id TEXT NOT NULL, valid_from TEXT NOT NULL, valid_to TEXT NOT NULL,
                fixed_vendor INTEGER NOT NULL DEFAULT 0, blocked INTEGER NOT NULL DEFAULT 0,
                supply_plant TEXT, payload_json TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS mrp_quota_arrangements (
                id TEXT PRIMARY KEY, company TEXT NOT NULL, plant TEXT NOT NULL, part_id TEXT NOT NULL,
                valid_from TEXT NOT NULL, valid_to TEXT NOT NULL, payload_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
        Ok(())
    }

    pub fn upsert_sto(conn: &Connection, sto: &StockTransferOrderRecord) -> ErpResult<()> {
        Self::ensure_companion_schema(conn)?;
        let now = format_utc(Utc::now());
        let payload_json = serde_json::to_string(sto)?;
        conn.execute(
            "INSERT INTO proj_stos (sto_id, company, supplying_plant, receiving_plant, part_id,
                qty_ordered_str, qty_in_transit_str, qty_received_str, due_date, status, segment,
                payload_json, updated_seq, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13)
             ON CONFLICT(sto_id) DO UPDATE SET
                supplying_plant = excluded.supplying_plant,
                receiving_plant = excluded.receiving_plant,
                part_id = excluded.part_id,
                qty_ordered_str = excluded.qty_ordered_str,
                qty_in_transit_str = excluded.qty_in_transit_str,
                qty_received_str = excluded.qty_received_str,
                due_date = excluded.due_date,
                status = excluded.status,
                segment = excluded.segment,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                sto.sto_id,
                sto.company.as_str(),
                sto.supplying_plant.as_str(),
                sto.receiving_plant.as_str(),
                sto.part_id.as_str(),
                sto.qty_ordered.normalize().to_string(),
                sto.qty_in_transit.normalize().to_string(),
                sto.qty_received.normalize().to_string(),
                sto.due_date.map(|d| d.to_string()),
                sto.status,
                sto.segment,
                payload_json,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn list_stos(conn: &Connection, company: &str) -> ErpResult<Vec<StockTransferOrderRecord>> {
        Self::ensure_companion_schema(conn)?;
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM proj_stos WHERE company = ?1 ORDER BY due_date ASC, sto_id ASC",
        )?;
        let rows = stmt.query_map(params![company], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn upsert_eco(conn: &Connection, eco: &EcoRecord) -> ErpResult<()> {
        Self::ensure_companion_schema(conn)?;
        let now = format_utc(Utc::now());
        let payload_json = serde_json::to_string(eco)?;
        conn.execute(
            "INSERT INTO proj_ecos (eco_id, company, part_id, from_rev, to_rev, title, status,
                process_kind, before_file_id, after_file_id, payload_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
             ON CONFLICT(eco_id) DO UPDATE SET
                part_id = excluded.part_id,
                from_rev = excluded.from_rev,
                to_rev = excluded.to_rev,
                title = excluded.title,
                status = excluded.status,
                process_kind = excluded.process_kind,
                before_file_id = excluded.before_file_id,
                after_file_id = excluded.after_file_id,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                eco.eco_id,
                eco.company.as_str(),
                eco.part_id.as_str(),
                eco.from_rev.as_str(),
                eco.to_rev.as_str(),
                eco.title,
                eco.status,
                eco.process_kind,
                eco.before_file_id,
                eco.after_file_id,
                payload_json,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn list_ecos(conn: &Connection, company: &str) -> ErpResult<Vec<EcoRecord>> {
        Self::ensure_companion_schema(conn)?;
        let mut stmt = conn.prepare(
            "SELECT eco_id, company, part_id, from_rev, to_rev, title, status,
                    process_kind, before_file_id, after_file_id, payload_json
             FROM proj_ecos
             WHERE company = ?1
             ORDER BY updated_at DESC, eco_id ASC",
        )?;
        let rows = stmt.query_map(params![company], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                eco_id,
                row_company,
                part_id,
                from_rev,
                to_rev,
                title,
                status,
                process_kind,
                before_file_id,
                after_file_id,
                payload_json,
            ) = r?;
            if let Ok(eco) = serde_json::from_str::<EcoRecord>(&payload_json) {
                out.push(eco);
            } else {
                out.push(synthesize_eco_record_from_row(
                    eco_id,
                    row_company,
                    part_id,
                    from_rev,
                    to_rev,
                    title,
                    status,
                    process_kind,
                    before_file_id,
                    after_file_id,
                    &payload_json,
                ));
            }
        }
        Ok(out)
    }

    pub fn upsert_pir(conn: &Connection, pir: &ForecastPirRecord) -> ErpResult<()> {
        Self::ensure_companion_schema(conn)?;
        let now = format_utc(Utc::now());
        let payload_json = serde_json::to_string(pir)?;
        conn.execute(
            "INSERT INTO mrp_pirs (pir_id, company, plant, part_id, period_date, qty_str,
                consumed_qty_str, consumption_mode, bwd_days, fwd_days, version, active, payload_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(pir_id) DO UPDATE SET
                plant = excluded.plant,
                part_id = excluded.part_id,
                period_date = excluded.period_date,
                qty_str = excluded.qty_str,
                consumed_qty_str = excluded.consumed_qty_str,
                consumption_mode = excluded.consumption_mode,
                bwd_days = excluded.bwd_days,
                fwd_days = excluded.fwd_days,
                version = excluded.version,
                active = excluded.active,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                pir.pir_id,
                pir.company.as_str(),
                pir.plant_id.as_str(),
                pir.part_id.as_str(),
                pir.period_date.to_string(),
                pir.qty.normalize().to_string(),
                pir.consumed_qty.normalize().to_string(),
                pir.consumption_mode,
                i64::from(pir.bwd_days),
                i64::from(pir.fwd_days),
                pir.version,
                i64::from(pir.active),
                payload_json,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn list_pirs(conn: &Connection, company: &str) -> ErpResult<Vec<ForecastPirRecord>> {
        Self::ensure_companion_schema(conn)?;
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM mrp_pirs WHERE company = ?1 ORDER BY period_date ASC, pir_id ASC",
        )?;
        let rows = stmt.query_map(params![company], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn upsert_source_list(conn: &Connection, rec: &SourceListRecord) -> ErpResult<()> {
        Self::ensure_companion_schema(conn)?;
        let now = format_utc(Utc::now());
        let payload_json = serde_json::to_string(rec)?;
        conn.execute(
            "INSERT INTO mrp_source_lists (id, company, plant, part_id, vendor_id, valid_from,
                valid_to, fixed_vendor, blocked, supply_plant, payload_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                plant = excluded.plant,
                part_id = excluded.part_id,
                vendor_id = excluded.vendor_id,
                valid_from = excluded.valid_from,
                valid_to = excluded.valid_to,
                fixed_vendor = excluded.fixed_vendor,
                blocked = excluded.blocked,
                supply_plant = excluded.supply_plant,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                rec.id,
                rec.company.as_str(),
                rec.plant_id.as_str(),
                rec.part_id.as_str(),
                rec.vendor_id.as_str(),
                rec.valid_from.to_string(),
                rec.valid_to.to_string(),
                i64::from(rec.fixed_vendor),
                i64::from(rec.blocked),
                rec.supply_plant.as_ref().map(|p| p.as_str()),
                payload_json,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn list_source_lists(conn: &Connection, company: &str) -> ErpResult<Vec<SourceListRecord>> {
        Self::ensure_companion_schema(conn)?;
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM mrp_source_lists WHERE company = ?1 ORDER BY plant ASC, part_id ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![company], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn upsert_quota_arrangement(
        conn: &Connection,
        rec: &QuotaArrangementRecord,
    ) -> ErpResult<()> {
        Self::ensure_companion_schema(conn)?;
        let now = format_utc(Utc::now());
        let payload_json = serde_json::to_string(rec)?;
        conn.execute(
            "INSERT INTO mrp_quota_arrangements (id, company, plant, part_id, valid_from, valid_to,
                payload_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                plant = excluded.plant,
                part_id = excluded.part_id,
                valid_from = excluded.valid_from,
                valid_to = excluded.valid_to,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                rec.id,
                rec.company.as_str(),
                rec.plant_id.as_str(),
                rec.part_id.as_str(),
                rec.valid_from.to_string(),
                rec.valid_to.to_string(),
                payload_json,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn list_quota_arrangements(
        conn: &Connection,
        company: &str,
    ) -> ErpResult<Vec<QuotaArrangementRecord>> {
        Self::ensure_companion_schema(conn)?;
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM mrp_quota_arrangements WHERE company = ?1 ORDER BY plant ASC, part_id ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![company], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use bomcad_erp_core::{
        AccountCode, AccountType, BinId, CompanyCode, Currency, CustomerId, ErpError, PartId,
        PlantId, Revision, SerialNo, StorageLocation, Unit, VendorId, WbsId, accounts,
    };
    use chrono::NaiveDate;
    use rusqlite::Connection;
    use rust_decimal::Decimal;

    use crate::coa_templates::{UpsertAccountInput, coa_template_for_profile};
    use crate::store::{ListQuery, MasterStore};
    use crate::types::*;

    fn open_test_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        MasterStore::init_schema(&conn).expect("init master schema");
        // Verify idempotency
        MasterStore::init_schema(&conn).expect("idempotent re-init");
        conn
    }

    fn d(s: &str) -> Decimal {
        s.parse::<Decimal>().expect("valid decimal literal")
    }

    fn date(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn roundtrip_entity<T>(conn: &Connection, initial: T, updated: T)
    where
        T: MasterEntity + PartialEq + std::fmt::Debug,
    {
        let created = MasterStore::create(conn, &initial).expect("create entity");
        assert_eq!(created.version, 1);
        assert_eq!(created.entity_kind, T::KIND);
        assert_eq!(created.data, initial);

        // Duplicate create must fail
        let dup_err = MasterStore::create(conn, &initial).unwrap_err();
        assert!(matches!(dup_err, ErpError::Validation(_)));

        // Get round-trip
        let fetched = MasterStore::get::<T>(conn, initial.entity_id())
            .expect("get entity")
            .expect("entity exists");
        assert_eq!(fetched.version, 1);
        assert_eq!(fetched.data, initial);

        // Stale OCC update must fail with ConcurrencyConflict
        let stale = MasterStore::update(conn, &updated, 99).unwrap_err();
        assert!(matches!(
            stale,
            ErpError::ConcurrencyConflict {
                expected: 99,
                actual: 1,
                ..
            }
        ));

        // Valid OCC update increments version to 2
        let saved = MasterStore::update(conn, &updated, 1).expect("update entity");
        assert_eq!(saved.version, 2);
        assert_eq!(saved.data, updated);

        // Archive with stale version fails
        let arch_conflict =
            MasterStore::archive(conn, T::KIND, initial.entity_id(), 1).unwrap_err();
        assert!(matches!(
            arch_conflict,
            ErpError::ConcurrencyConflict {
                expected: 1,
                actual: 2,
                ..
            }
        ));

        // Archive at version 2 -> version 3
        let archived_ver =
            MasterStore::archive(conn, T::KIND, initial.entity_id(), 2).expect("archive entity");
        assert_eq!(archived_ver, 3);

        // Excluded from default list while archived
        let active_list = MasterStore::list::<T>(
            conn,
            &ListQuery {
                company: Some(initial.company_code().to_string()),
                ..Default::default()
            },
        )
        .expect("list active");
        assert!(
            active_list
                .items
                .iter()
                .all(|e| e.id != initial.entity_id())
        );

        // Update while archived fails
        let archived_update = MasterStore::update(conn, &updated, 3).unwrap_err();
        assert!(matches!(archived_update, ErpError::Validation(_)));

        // Restore at version 3 -> version 4
        let restored_ver =
            MasterStore::restore(conn, T::KIND, initial.entity_id(), 3).expect("restore entity");
        assert_eq!(restored_ver, 4);

        let after_restore = MasterStore::get::<T>(conn, initial.entity_id())
            .expect("get after restore")
            .expect("still present");
        assert_eq!(after_restore.version, 4);
        assert_eq!(after_restore.status, updated.status_str());
    }

    #[test]
    fn all_21_entities_full_crud_and_occ_roundtrip() {
        let conn = open_test_db();
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");

        // 1. CompanyRecord
        let company1 = CompanyRecord {
            company_code: co.clone(),
            legal_name: "Prairie Ridge Farms LLC".into(),
            business_profile: BusinessProfile::AgFarm,
            base_currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: "47-1234567".into(),
            street: "100 Section Line Rd".into(),
            city: "Ames".into(),
            state: "IA".into(),
            postal_code: "50010".into(),
            country_iso2: "US".into(),
            phone: Some("515-555-0100".into()),
            email: Some("office@prairieridge.example".into()),
            website: None,
            remit_to_note: Some("Make checks payable to Prairie Ridge Farms LLC".into()),
            logo_base64: None,
            show_barcode: true,
            multi_entity_group_id: Some("GRP-MIDWEST".into()),
        };
        let mut company2 = company1.clone();
        company2.legal_name = "Prairie Ridge Family Farms LLC".into();
        roundtrip_entity(&conn, company1, company2);

        // 2. PlantRecord
        let plant1 = PlantRecord {
            plant_id: plant.clone(),
            company: co.clone(),
            name: "Main CNC & Assembly Plant".into(),
            address: PostalAddress {
                street: "500 Industrial Pkwy".into(),
                street2: None,
                city: "Columbus".into(),
                state: "OH".into(),
                postal_code: "43215".into(),
                country_iso2: "US".into(),
            },
            country_iso2: "US".into(),
            timezone: "America/New_York".into(),
            calendar_code: "US-MFG-5DAY".into(),
        };
        let mut plant2 = plant1.clone();
        plant2.name = "Columbus Plant 1".into();
        roundtrip_entity(&conn, plant1, plant2);

        // 3. WarehouseBinRecord
        let bin1 = WarehouseBinRecord {
            id: "BIN-A01".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            sloc: StorageLocation::new("RAW"),
            zone: "BAR-RACK".into(),
            bin_code: BinId::new("A-01-01"),
            barcode: Some("BC-A0101".into()),
            max_weight_kg: Some(d("2500.00")),
            abc_class: Some(AbcClass::A),
            active: true,
        };
        let mut bin2 = bin1.clone();
        bin2.zone = "BAR-RACK-NORTH".into();
        roundtrip_entity(&conn, bin1, bin2);

        // 4. CustomerRecord (with rich CustomerProperty lawn/service metadata)
        let cust1 = CustomerRecord {
            id: CustomerId::new("CUST-001"),
            company: co.clone(),
            code: "C-GREEN-01".into(),
            name: "Oakwood Estates HOA".into(),
            email: Some("board@oakwood.example".into()),
            phone: Some("614-555-0199".into()),
            sms_opt_in: true,
            billing_address: Some(PostalAddress {
                street: "12 Oakwood Dr".into(),
                street2: None,
                city: "Dublin".into(),
                state: "OH".into(),
                postal_code: "43017".into(),
                country_iso2: "US".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(d("25000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: Some("pm_card_4242".into()),
            properties: vec![CustomerProperty {
                property_id: "PROP-01".into(),
                label: "Clubhouse Lawn".into(),
                street: "12 Oakwood Dr".into(),
                city: "Dublin".into(),
                state: "OH".into(),
                postal_code: "43017".into(),
                lot_sqft: Some(d("18500.50")),
                gate_code: Some("#4821".into()),
                dog_warning: true,
                mowing_height_in: Some(d("3.5")),
                tax_zone: Some("OH-FRANKLIN".into()),
                notes: Some("Keep south gate latched".into()),
            }],
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        };
        let mut cust2 = cust1.clone();
        cust2.payment_terms_days = 15;
        roundtrip_entity(&conn, cust1, cust2);

        // 5. VendorRecord (with 1099 tracking & subcontractor flag)
        let vend1 = VendorRecord {
            id: VendorId::new("VEND-001"),
            company: co.clone(),
            code: "V-ANODIZE-01".into(),
            name: "Midwest Precision Anodizing".into(),
            email: Some("quotes@midwestanodize.example".into()),
            phone: Some("614-555-0144".into()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: Some("31-9876543".into()),
            legal_entity_type: Some("LLC".into()),
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            default_expense_account: Some(AccountCode::new("5020")),
            is_subcontractor: true,
            intercompany_partner: None,
        };
        let mut vend2 = vend1.clone();
        vend2.form_1099_type = Form1099Type::MiscRent;
        roundtrip_entity(&conn, vend1, vend2);

        // 6. ItemRecord (bar stock UOM + 6dp cost + full SAP MRP 1-4)
        let mut plant_mrp = BTreeMap::new();
        plant_mrp.insert(
            plant.as_str().to_string(),
            PlantMrpSettings {
                mrp_type: MrpType::PD,
                mrp_controller: "M01".into(),
                planning_strategy: PlanningStrategy::PlanningWithFinalAssembly40,
                lot_sizing: MrpLotSizing::FX,
                fixed_lot_size: Some(d("50")),
                min_lot_size: Some(d("10")),
                max_lot_size: Some(d("500")),
                max_stock_level: Some(d("750")),
                reorder_point: Some(d("40")),
                rounding_value: Some(d("5")),
                planning_calendar: Some("US-6DAY".into()),
                safety_stock: d("25"),
                safety_time_days: 2,
                gr_processing_days: 1,
                planning_time_fence_days: 14,
                lead_time_days: 7,
                assembly_scrap_pct: d("2.5"),
                special_procurement: SpecialProcurement::Subcontract30,
                source_plant: None,
                discontinuation_date: None,
                followup_item_id: None,
                approved_substitutes: vec!["BAR-6061-ALT".into()],
                preferred_vendor_id: Some(VendorId::new("VEND-001")),
                pir_price_breaks: vec![
                    PirBreak {
                        min_qty: d("1"),
                        unit_price_6dp: d("1.450000"),
                        currency: Currency::USD,
                        lead_time_days: Some(5),
                    },
                    PirBreak {
                        min_qty: d("100"),
                        unit_price_6dp: d("1.185000"),
                        currency: Currency::USD,
                        lead_time_days: Some(3),
                    },
                ],
                purchasing_group: None,
                procurement_type: None,
                material_status: None,
                ..PlantMrpSettings::default()
            },
        );
        let item1 = ItemRecord {
            id: PartId::new("ITEM-6061-BAR"),
            company: co.clone(),
            sku: "AL6061-2X144".into(),
            name: "6061-T6 Aluminum 2in Round Bar".into(),
            description: "12-foot extruded aerospace bar stock".into(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::In,
            uom_conversions: vec![UomConversion {
                from_unit: "BAR".into(),
                to_unit: "IN".into(),
                factor: d("144"),
                alloy: Some("6061-T6".into()),
                density_lb_per_in3: Some(d("0.0975")),
                cross_section_in2: Some(d("3.141593")),
                saw_kerf_in: Some(d("0.125")),
            }],
            standard_unit_cost_6dp: d("1.452500"),
            default_sell_price: d("2.85"),
            revenue_account: Some(AccountCode::new(accounts::PRODUCT_REVENUE)),
            cogs_account: Some(AccountCode::new(accounts::COGS)),
            inventory_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            service_tax_category: None,
            cad_part_id: Some("part_spindle_mount".into()),
            cad_file: Some("cad/spindle_mount.step".into()),
            cad_digest: Some("sha256:abc123".into()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".into()),
            plant_mrp,
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        };
        let mut item2 = item1.clone();
        item2.standard_unit_cost_6dp = d("1.500000");
        roundtrip_entity(&conn, item1, item2);

        // Verify indexed get_by_code works for SKU lookup
        let by_sku = MasterStore::get_by_code::<ItemRecord>(&conn, "US01", "AL6061-2X144")
            .expect("get_by_code")
            .expect("sku exists");
        assert_eq!(by_sku.data.standard_unit_cost_6dp, d("1.500000"));

        // 7. ServiceItemRecord
        let svc1 = ServiceItemRecord {
            id: "SVC-MOW-STD".into(),
            company: co.clone(),
            code: "MOW-WEEKLY".into(),
            name: "Weekly Commercial Lawn Mowing".into(),
            description: "Mow, edge, trim, and blow walkways".into(),
            rate_kind: ServiceRateKind::Flat,
            rate: d("145.00"),
            unit: Unit::Ea,
            default_crew_duration_minutes: Some(45),
            taxable_by_default: true,
            service_tax_category: Some("lawn_care".into()),
            revenue_account: Some(AccountCode::new("4010")),
        };
        let mut svc2 = svc1.clone();
        svc2.rate = d("155.00");
        roundtrip_entity(&conn, svc1, svc2);

        // 8. BomRecord
        let bom1 = BomRecord {
            id: "BOM-HUB-A".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("ITEM-HUB-ASM"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from: Some(date(2026, 1, 1)),
            valid_to: None,
            base_qty: d("1"),
            lines: vec![BomLineRecord {
                component_item_id: PartId::new("ITEM-6061-BAR"),
                qty_per: d("4.125"),
                unit: Unit::In,
                fixed_qty: false,
                component_scrap_pct: d("3.0"),
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            }],
        };
        let mut bom2 = bom1.clone();
        bom2.revision = Revision::new("B");
        bom2.lines[0].fixed_qty = true;
        let err = MasterStore::create(&conn, &bom2).unwrap_err();
        assert!(err.to_string().contains("Include waste"));
        bom2.lines[0].component_scrap_pct = Decimal::ZERO;
        bom2.base_qty = d("10");
        assert_eq!(
            bom2.lines[0].requirement(bom2.base_qty, d("200")),
            d("4.125")
        );
        roundtrip_entity(&conn, bom1, bom2);

        // 9. RoutingRecord
        let rtg1 = RoutingRecord {
            id: "RTG-HUB-A".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            item_id: PartId::new("ITEM-HUB-ASM"),
            revision: Revision::new("A"),
            ops: vec![
                RoutingOpRecord {
                    op_seq: 10,
                    name: "5-Axis CNC Mill".into(),
                    work_center_id: "WC-HAAS-UMC750".into(),
                    setup_minutes: d("45"),
                    run_minutes_per_unit: d("12.5"),
                    is_outside_process: false,
                    subcontract_vendor_id: None,
                    outside_min_lot_charge: None,
                    outside_per_unit_charge: None,
                    inspection_plan_id: Some("INSP-FIRST-ART".into()),
                },
                RoutingOpRecord {
                    op_seq: 20,
                    name: "Type III Hard Anodize".into(),
                    work_center_id: "WC-OUTSIDE".into(),
                    setup_minutes: d("0"),
                    run_minutes_per_unit: d("0"),
                    is_outside_process: true,
                    subcontract_vendor_id: Some(VendorId::new("VEND-001")),
                    outside_min_lot_charge: Some(d("175.00")),
                    outside_per_unit_charge: Some(d("4.25")),
                    inspection_plan_id: None,
                },
            ],
        };
        let mut rtg2 = rtg1.clone();
        rtg2.revision = Revision::new("B");
        roundtrip_entity(&conn, rtg1, rtg2);

        // 10. WorkCenterRecord
        let wc1 = WorkCenterRecord {
            id: "WC-HAAS-UMC750".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            code: "UMC-750".into(),
            name: "Haas UMC-750 5-Axis Mill".into(),
            daily_capacity_minutes: 960,
            shifts_per_day: 2,
            machine_count: 1,
            labor_rate_per_hr: d("42.50"),
            setup_rate_per_hr: Some(d("65.00")),
            machine_overhead_rate_per_hr: d("95.00"),
            alternate_wc_id: Some("WC-HAAS-VF4".into()),
            equipment_ids: vec!["EQ-UMC750-01".into()],
        };
        let mut wc2 = wc1.clone();
        wc2.machine_overhead_rate_per_hr = d("105.00");
        roundtrip_entity(&conn, wc1, wc2);

        // 11. SalesOrderRecord
        let so1 = SalesOrderRecord {
            id: "SO-2026-0001".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            customer_id: CustomerId::new("CUST-001"),
            customer_po: Some("PO-CLIENT-882".into()),
            order_date: date(2026, 3, 10),
            requested_date: Some(date(2026, 3, 24)),
            currency: Currency::USD,
            payment_terms_days: 30,
            bill_to: None,
            ship_to: None,
            status: SalesOrderStatus::Confirmed,
            lines: vec![SalesOrderLineRecord {
                line_no: 1,
                item_id: PartId::new("ITEM-HUB-ASM"),
                description: "Anodized Bearing Hub".into(),
                qty_ordered: d("25"),
                qty_shipped: d("0"),
                unit: Unit::Ea,
                unit_price: d("84.00"),
                requested_date: Some(date(2026, 3, 24)),
                wbs_id: None,
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            }],
            delivery_block: None,
            billing_block: None,
            credit_status: None,
            partners: None,
            notes: Vec::new(),
        };
        let mut so2 = so1.clone();
        so2.status = SalesOrderStatus::InProduction;
        roundtrip_entity(&conn, so1, so2);

        // 12. QuoteEstimateRecord (with CNC Qty Break Options!)
        let q1 = QuoteEstimateRecord {
            id: "QT-2026-0001".into(),
            company: co.clone(),
            customer_id: CustomerId::new("CUST-001"),
            revision: 1,
            quote_date: date(2026, 3, 1),
            valid_until: Some(date(2026, 3, 31)),
            title: "Bearing Hub — Qty 1 / 5 / 10 / 25".into(),
            mode: QuoteMode::MutuallyExclusiveQtyBreaks,
            lines: vec![],
            qty_options: vec![
                QuoteQtyBreakOption {
                    option_id: "OPT-1".into(),
                    label: "Qty 1".into(),
                    qty: d("1"),
                    setup_fee: d("250.00"),
                    unit_price: d("140.00"),
                    total_price: d("390.00"),
                    lead_time_days: Some(5),
                    selected: false,
                    batch: None,
                },
                QuoteQtyBreakOption {
                    option_id: "OPT-25".into(),
                    label: "Qty 25".into(),
                    qty: d("25"),
                    setup_fee: d("250.00"),
                    unit_price: d("74.00"),
                    total_price: d("2100.00"),
                    lead_time_days: Some(10),
                    selected: true,
                    batch: None,
                },
            ],
            tax_amount: d("0.00"),
            status: QuoteStatus::Sent,
            converted_invoice_ids: vec![],
            converted_so_id: None,
            approval_token: Some("tok_9f8a7b".into()),
            approved_at: None,
            notes: Some("Includes Type III black anodize".into()),
            customer_document: None,
        };
        let mut q2 = q1.clone();
        q2.status = QuoteStatus::Approved;
        q2.converted_so_id = Some("SO-2026-0001".into());
        roundtrip_entity(&conn, q1, q2);

        // 13. WorkOrderRecord
        let wo1 = WorkOrderRecord {
            id: "WO-2026-0001".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            item_id: PartId::new("ITEM-HUB-ASM"),
            revision: Revision::new("A"),
            qty_ordered: d("25"),
            qty_completed: d("0"),
            qty_scrapped: d("0"),
            qty_remake: d("0"),
            sales_order_id: Some("SO-2026-0001".into()),
            wbs_id: Some(WbsId::new("WBS-2026-10")),
            bom_id: Some("BOM-HUB-A".into()),
            routing_id: Some("RTG-HUB-A".into()),
            start_date: date(2026, 3, 12),
            due_date: date(2026, 3, 22),
            status: WorkOrderStatus::Released,
            cad_commit: Some("git:9c8d7e6".into()),
            quoted_total: Some(d("2100.00")),
            actual_material_cost: d("180.50"),
            actual_labor_cost: d("310.00"),
            actual_overhead_cost: d("420.00"),
            actual_outside_cost: d("281.25"),
            actual_scrap_cost: d("0.00"),
            priority: "normal".to_string(),
            is_rush: false,
            components: Vec::new(),
        };
        let mut wo2 = wo1.clone();
        wo2.status = WorkOrderStatus::Completed;
        wo2.qty_completed = d("25");
        roundtrip_entity(&conn, wo1, wo2);

        // 14. PurchaseOrderRecord (with 6-dp unit_cost + MTR cert + Landed Cost)
        let po1 = PurchaseOrderRecord {
            id: "PO-2026-0001".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            vendor_id: VendorId::new("VEND-001"),
            order_date: date(2026, 3, 11),
            expected_date: Some(date(2026, 3, 18)),
            currency: Currency::USD,
            is_subcontract: true,
            parent_wo_id: Some("WO-2026-0001".into()),
            status: PurchaseOrderStatus::Issued,
            lines: vec![PoLineRecord {
                line_no: 1,
                item_id: PartId::new("ITEM-6061-BAR"),
                description: "6061-T6 2in Round Bar".into(),
                unit_cost: d("1.452500"),
                unit: Unit::In,
                qty_ordered: d("288"),
                qty_received: d("0"),
                require_mtr_cert: true,
                item_category: "stock".to_string(),
                expense_account: None,
                cost_center: None,
                vendor_promise_date: None,
                work_order_id: None,
                wbs_id: None,
                required_date: None,
                vendor_confirmed_date: None,
            }],
            landed_cost_charges: vec![LandedCostLine {
                charge_type: "freight".into(),
                description: "LTL Metal Freight".into(),
                amount: d("95.00"),
                currency: Currency::USD,
                allocation_method: LandedCostAllocationMethod::ByWeight,
                vendor_id: None,
            }],
            required_date: None,
            vendor_confirmed_date: None,
            vendor_ack_status: None,
            carrier: None,
            tracking_number: None,
            expedite_notes: Vec::new(),
        };
        let mut po2 = po1.clone();
        po2.status = PurchaseOrderStatus::Received;
        roundtrip_entity(&conn, po1, po2);

        // 15. PurchaseRequisitionRecord
        let pr1 = PurchaseRequisitionRecord {
            id: "PR-2026-0001".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            item_id: PartId::new("ITEM-6061-BAR"),
            qty: d("288"),
            unit: Unit::In,
            needed_date: date(2026, 3, 15),
            source_planned_order_id: Some("PLO-2026-0001".into()),
            preferred_vendor_id: Some(VendorId::new("VEND-001")),
            buyer: Some("derek".into()),
            status: PurchaseRequisitionStatus::Open,
            converted_po_id: None,
            item_category: "stock".to_string(),
            description: None,
            expense_account: None,
            cost_center: None,
            work_order_id: None,
            estimated_unit_cost: None,
            currency: None,
        };
        let mut pr2 = pr1.clone();
        pr2.status = PurchaseRequisitionStatus::Converted;
        pr2.converted_po_id = Some("PO-2026-0001".into());
        roundtrip_entity(&conn, pr1, pr2);

        // 16. PlannedOrderRecord
        let plo1 = PlannedOrderRecord {
            id: "PLO-2026-0001".into(),
            company: co.clone(),
            plant_id: plant.clone(),
            part_id: PartId::new("ITEM-6061-BAR"),
            segment: Some("net".into()),
            kind: PlannedOrderKind::Buy,
            qty: d("288"),
            start_date: date(2026, 3, 8),
            due_date: date(2026, 3, 15),
            firmed: false,
            root_pegging_ref: Some("SO-2026-0001".into()),
            source_plant: None,
            status: PlannedOrderStatus::Planned,
            converted_ref: None,
        };
        let mut plo2 = plo1.clone();
        plo2.firmed = true;
        plo2.status = PlannedOrderStatus::Firmed;
        roundtrip_entity(&conn, plo1, plo2);

        // 17. FixedAssetRecord (ag combine / breeding livestock / MACRS)
        let fa1 = FixedAssetRecord {
            id: "FA-2026-0001".into(),
            company: co.clone(),
            asset_tag: "COMB-S780".into(),
            name: "John Deere S780 Combine".into(),
            category: "Farm Machinery".into(),
            serial_no: Some(SerialNo::new("1H0S780SJP0812345")),
            in_service_date: date(2026, 2, 15),
            cost_basis: d("485000.00"),
            salvage_value: d("85000.00"),
            accumulated_depreciation: d("0.00"),
            asset_account: AccountCode::new("1500"),
            accum_depr_account: AccountCode::new("1590"),
            depr_expense_account: AccountCode::new("6140"),
            depreciation_method: DepreciationMethod::Macrs7,
            livestock_class: LivestockClass::None,
            enterprise_tag: Some("CORN-2026".into()),
            disposed_date: None,
            disposal_proceeds: None,
            status: FixedAssetStatus::InService,
        };
        let mut fa2 = fa1.clone();
        fa2.accumulated_depreciation = d("69285.71");
        roundtrip_entity(&conn, fa1, fa2);

        // 18. LoanRecord
        let loan1 = LoanRecord {
            id: "LOAN-2026-0001".into(),
            company: co.clone(),
            lender_vendor_id: Some(VendorId::new("VEND-001")),
            name: "Farm Credit Operating LOC".into(),
            kind: LoanKind::OperatingLoc,
            liability_account: AccountCode::new("2510"),
            interest_expense_account: AccountCode::new("6215"),
            original_principal: d("250000.00"),
            current_balance: d("110000.00"),
            credit_limit: Some(d("350000.00")),
            annual_interest_rate_pct: d("7.25"),
            origination_date: date(2026, 1, 15),
            maturity_date: Some(date(2027, 1, 15)),
            payment_frequency: PaymentFrequency::Quarterly,
            status: LoanStatus::Active,
        };
        let mut loan2 = loan1.clone();
        loan2.current_balance = d("95000.00");
        roundtrip_entity(&conn, loan1, loan2);

        // 19. TaxProfileRecord
        let mut svc_tax = BTreeMap::new();
        svc_tax.insert("lawn_care".into(), true);
        svc_tax.insert("snow_removal".into(), false);
        let tax1 = TaxProfileRecord {
            id: "TAX-US01".into(),
            company: co.clone(),
            nexus_states: vec!["OH".into(), "IA".into()],
            filing_frequency: TaxFilingFrequency::Quarterly,
            default_origin_state: "OH".into(),
            default_origin_zip: "43215".into(),
            custom_rate_overrides: vec![TaxRateOverride {
                jurisdiction: "US-OH-43215".into(),
                label: "Franklin County OH".into(),
                rate: d("0.075"),
                effective_from: Some(date(2026, 1, 1)),
                effective_to: None,
            }],
            service_taxability_overrides: svc_tax,
            exemption_certs: vec![ExemptionCertRecord {
                cert_no: "OH-RESALE-9921".into(),
                customer_id: CustomerId::new("CUST-001"),
                state: "OH".into(),
                reason: "resale".into(),
                issued_date: Some(date(2026, 1, 1)),
                expires_date: Some(date(2028, 12, 31)),
            }],
        };
        let mut tax2 = tax1.clone();
        tax2.nexus_states.push("TX".into());
        roundtrip_entity(&conn, tax1, tax2);

        // 20. RecurringScheduleRecord
        let rec1 = RecurringScheduleRecord {
            id: "REC-MOW-001".into(),
            company: co.clone(),
            schedule_kind: RecurringScheduleKind::ServiceJob,
            name: "Oakwood Weekly Mowing".into(),
            customer_id: Some(CustomerId::new("CUST-001")),
            property_id: Some("PROP-01".into()),
            vendor_id: None,
            cadence: RecurringCadence::Weekly,
            day_of_week_or_month: 3,
            next_run_date: date(2026, 4, 8),
            end_date: Some(date(2026, 10, 28)),
            auto_send: true,
            auto_charge: true,
            template_json: serde_json::json!({"service_id": "SVC-MOW-STD", "qty": "1"}),
            active: true,
        };
        let mut rec2 = rec1.clone();
        rec2.next_run_date = date(2026, 4, 15);
        roundtrip_entity(&conn, rec1, rec2);

        // 21. BankConnectionRecord
        let bank1 = BankConnectionRecord {
            id: "BANK-CHK-001".into(),
            company: co.clone(),
            account_code: AccountCode::new(accounts::CASH),
            institution_name: "First Midwest Bank".into(),
            account_mask: "4829".into(),
            account_kind: BankAccountKind::Checking,
            provider: BankFeedProvider::ManualCsvOfx,
            invert_ofx_signs: false,
            last_synced_cursor: Some("ofx-2026-03-31".into()),
            last_synced_at: None,
            payee_rules: vec![PayeeRule {
                rule_id: "RULE-FUEL".into(),
                match_contains: "SHELL OIL".into(),
                target_account: AccountCode::new("6400"),
                vendor_id: None,
                customer_id: None,
                memo_template: Some("Fleet Fuel".into()),
                auto_apply: true,
            }],
        };
        let mut bank2 = bank1.clone();
        bank2.invert_ofx_signs = true;
        roundtrip_entity(&conn, bank1, bank2);

        // Confirm all 21 EntityKind buckets are populated!
        let counts = MasterStore::count_by_kind(&conn, Some("US01"), false).expect("count_by_kind");
        assert_eq!(counts.len(), 21);
        for kind in EntityKind::ALL {
            assert_eq!(counts.get(&kind), Some(&1), "missing count for {kind}");
        }

        // Confirm dynamic get_raw / list_raw work
        let raw_item = MasterStore::get_raw(&conn, EntityKind::Item, "ITEM-6061-BAR")
            .expect("get_raw")
            .expect("raw item exists");
        assert_eq!(raw_item.code.as_deref(), Some("AL6061-2X144"));

        let raw_list = MasterStore::list_raw(
            &conn,
            EntityKind::Customer,
            &ListQuery {
                search: Some("clubhouse".into()),
                ..Default::default()
            },
        )
        .expect("list_raw");
        assert_eq!(raw_list.total, 1);
        assert_eq!(raw_list.items[0].id, "CUST-001");
    }

    #[test]
    fn list_filtering_search_and_pagination() {
        let conn = open_test_db();
        let co = CompanyCode::new("US01");
        for i in 1..=5 {
            let c = CustomerRecord {
                id: CustomerId::new(format!("CUST-{i:03}")),
                company: co.clone(),
                code: format!("C{i:03}"),
                name: format!("Acme Customer {i} (100% Verified)"),
                email: Some(format!("c{i}@acme.example")),
                phone: None,
                sms_opt_in: false,
                billing_address: None,
                shipping_address: None,
                payment_terms_days: 30,
                credit_limit: None,
                tax_exempt: false,
                exemption_cert_no: None,
                saved_payment_ref: None,
                properties: vec![],
                credit_hold: false,
                delivery_block: None,
                billing_block: None,
                contacts: Vec::new(),
                customer_tier: None,
                price_list_id: None,
            };
            MasterStore::create(&conn, &c).expect("create customer");
        }

        // Archive CUST-005
        MasterStore::archive(&conn, EntityKind::Customer, "CUST-005", 1).expect("archive 5");

        // Pagination over 4 active records
        let page1 = MasterStore::list::<CustomerRecord>(
            &conn,
            &ListQuery {
                company: Some("US01".into()),
                limit: Some(2),
                offset: 0,
                ..Default::default()
            },
        )
        .expect("page 1");
        assert_eq!(page1.total, 4);
        assert_eq!(page1.items.len(), 2);

        let page2 = MasterStore::list::<CustomerRecord>(
            &conn,
            &ListQuery {
                company: Some("US01".into()),
                limit: Some(2),
                offset: 2,
                ..Default::default()
            },
        )
        .expect("page 2");
        assert_eq!(page2.total, 4);
        assert_eq!(page2.items.len(), 2);

        // Literal LIKE escaping for '%'
        let pct_search = MasterStore::list::<CustomerRecord>(
            &conn,
            &ListQuery {
                search: Some("100%".into()),
                ..Default::default()
            },
        )
        .expect("search literal %");
        assert_eq!(pct_search.total, 4);

        // Include archived sees all 5
        let all = MasterStore::list::<CustomerRecord>(
            &conn,
            &ListQuery {
                include_archived: true,
                ..Default::default()
            },
        )
        .expect("include archived");
        assert_eq!(all.total, 5);

        // Explicit status = archived sees only CUST-005
        let only_archived = MasterStore::list::<CustomerRecord>(
            &conn,
            &ListQuery {
                status: Some("archived".into()),
                ..Default::default()
            },
        )
        .expect("only archived");
        assert_eq!(only_archived.total, 1);
        assert_eq!(only_archived.items[0].id, "CUST-005");
    }

    #[test]
    fn auto_numbering_sequences_are_monotonic_and_isolated() {
        let conn = open_test_db();

        assert_eq!(
            MasterStore::next_number_for_year(&conn, "US01", "po", 2026).expect("po 1"),
            "PO-2026-0001"
        );
        assert_eq!(
            MasterStore::next_number_for_year(&conn, "US01", "PO", 2026).expect("po 2"),
            "PO-2026-0002"
        );
        // Different prefix
        assert_eq!(
            MasterStore::next_number_for_year(&conn, "US01", "WO", 2026).expect("wo 1"),
            "WO-2026-0001"
        );
        // Different company
        assert_eq!(
            MasterStore::next_number_for_year(&conn, "DE01", "PO", 2026).expect("de po 1"),
            "PO-2026-0001"
        );
        // Different year
        assert_eq!(
            MasterStore::next_number_for_year(&conn, "US01", "PO", 2027).expect("po 2027 1"),
            "PO-2027-0001"
        );
        // Current-year convenience helper
        let inv = MasterStore::next_number(&conn, "US01", "INV").expect("inv");
        assert!(inv.starts_with("INV-") && inv.ends_with("-0001"));
    }

    #[test]
    fn all_six_coa_templates_have_unique_codes_valid_parents_and_profile_rules() {
        let conn = open_test_db();

        for profile in BusinessProfile::ALL {
            let tpl = coa_template_for_profile(profile);
            assert!(!tpl.is_empty(), "empty template for {profile}");

            let mut seen = BTreeSet::new();
            for row in &tpl {
                assert!(
                    seen.insert(row.code),
                    "duplicate account code '{}' in {profile}",
                    row.code
                );
                if let Some(parent) = row.parent_code {
                    assert!(
                        seen.contains(parent),
                        "parent_code '{parent}' for '{}' not defined before child in {profile}",
                        row.code
                    );
                }
            }

            let co = format!("CO-{}", profile.as_str().to_ascii_uppercase());
            let seeded = MasterStore::seed_coa_for_profile(&conn, &co, profile)
                .expect("seed coa for profile");
            assert_eq!(seeded.len(), tpl.len());
        }

        // ag_farm: Schedule F + Form 4797 + ZERO SAP intercompany accounts
        let ag_codes: BTreeSet<&str> = coa_template_for_profile(BusinessProfile::AgFarm)
            .into_iter()
            .map(|a| a.code)
            .collect();
        for forbidden in [
            accounts::INTERCOMPANY_RECEIVABLE,
            accounts::INTERCOMPANY_PAYABLE,
            accounts::INTERCOMPANY_REVENUE,
            accounts::INTERCOMPANY_COGS,
            accounts::INTERCOMPANY_IN_TRANSIT,
        ] {
            assert!(!ag_codes.contains(forbidden), "ag_farm must not contain {forbidden}");
        }
        assert!(ag_codes.contains("2510")); // Farm Credit Operating LOC
        assert!(ag_codes.contains("2520")); // Combine & Machinery Term Loan
        assert!(ag_codes.contains("4900")); // Breeding Livestock Sales (Form 4797)
        assert!(ag_codes.contains("6320")); // Commodity Checkoff Fees
        assert!(ag_codes.contains("6325")); // Grain Drying

        // local_service: ZERO manufacturing/inventory/SAP clutter + service specifics
        let svc_codes: BTreeSet<&str> = coa_template_for_profile(BusinessProfile::LocalService)
            .into_iter()
            .map(|a| a.code)
            .collect();
        for forbidden in [
            accounts::INVENTORY_RAW,
            accounts::INVENTORY_WIP,
            accounts::INVENTORY_FG,
            accounts::GR_IR_CLEARING,
            accounts::INTERCOMPANY_RECEIVABLE,
            accounts::INTERCOMPANY_PAYABLE,
        ] {
            assert!(
                !svc_codes.contains(forbidden),
                "local_service must not contain {forbidden}"
            );
        }
        for required in ["1120", "1500", "2250", "2500", "4010", "4020", "4030", "6400"] {
            assert!(
                svc_codes.contains(required),
                "local_service missing {required}"
            );
        }

        // enterprise_mfg: contains canonical intercompany & FX codes
        let ent_codes: BTreeSet<&str> = coa_template_for_profile(BusinessProfile::EnterpriseMfg)
            .into_iter()
            .map(|a| a.code)
            .collect();
        for required in [
            accounts::INTERCOMPANY_RECEIVABLE,
            accounts::INTERCOMPANY_PAYABLE,
            accounts::INTERCOMPANY_REVENUE,
            accounts::INTERCOMPANY_COGS,
            accounts::INTERCOMPANY_IN_TRANSIT,
            accounts::CTA_FX_TRANSLATION,
            accounts::FX_REALIZED_GAIN_LOSS,
            accounts::FX_UNREALIZED_GAIN_LOSS,
        ] {
            assert!(
                ent_codes.contains(required),
                "enterprise_mfg missing {required}"
            );
        }
    }

    #[test]
    fn coa_customization_hierarchy_and_control_deactivation_rules() {
        let conn = open_test_db();
        MasterStore::seed_coa_for_profile(&conn, "FARM1", BusinessProfile::AgFarm)
            .expect("seed ag_farm");

        // Rename & re-nest an account; re-seeding must preserve customization
        let renamed = MasterStore::upsert_account(
            &conn,
            &UpsertAccountInput {
                code: AccountCode::new("6260"),
                company: CompanyCode::new("FARM1"),
                name: "Hybrid Corn & Soybean Seed".into(),
                account_type: AccountType::Expense,
                parent_code: Some(AccountCode::new("6000")),
                role: Some("expense".into()),
                tax_line_hint: Some("Schedule F Line 26".into()),
                is_control: false,
                is_active: true,
            },
        )
        .expect("rename seed account");
        assert_eq!(renamed.name, "Hybrid Corn & Soybean Seed");

        MasterStore::seed_coa_for_profile(&conn, "FARM1", BusinessProfile::AgFarm)
            .expect("idempotent re-seed");
        let after_reseed = MasterStore::get_account(&conn, "FARM1", "6260")
            .expect("get 6260")
            .expect("exists");
        assert_eq!(after_reseed.name, "Hybrid Corn & Soybean Seed");

        // Reject cyclic parent_code (1000 -> 1110 -> 1100 -> 1000)
        let cycle_err = MasterStore::upsert_account(
            &conn,
            &UpsertAccountInput {
                code: AccountCode::new("1000"),
                company: CompanyCode::new("FARM1"),
                name: "Farm Assets".into(),
                account_type: AccountType::Asset,
                parent_code: Some(AccountCode::new("1110")),
                role: None,
                tax_line_hint: None,
                is_control: false,
                is_active: true,
            },
        )
        .unwrap_err();
        assert!(matches!(cycle_err, ErpError::Validation(_)));

        // Non-zero control account (1200 AR) resists deactivation
        let blocked = MasterStore::deactivate_account(&conn, "FARM1", "1200", d("450.00"))
            .unwrap_err();
        assert!(matches!(blocked, ErpError::Validation(_)));

        // Zero-balance control account (1200 AR) CAN be deactivated and reactivated
        let deactivated = MasterStore::deactivate_account(&conn, "FARM1", "1200", Decimal::ZERO)
            .expect("zero-balance control account deactivates");
        assert!(!deactivated.is_active);

        let active_only =
            MasterStore::list_accounts(&conn, "FARM1", false).expect("list active accounts");
        assert!(active_only.iter().all(|a| a.code.as_str() != "1200"));

        let reactivated =
            MasterStore::reactivate_account(&conn, "FARM1", "1200").expect("reactivate 1200");
        assert!(reactivated.is_active);
    }

    #[test]
    fn list_ecos_tolerates_legacy_agent_payload_rows() {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        MasterStore::ensure_companion_schema(&conn).expect("schema");
        // Simulate an older/agent-written proj_ecos row whose payload_json is a raw ProposalPayload
        // (missing EcoRecord required fields like `company`, `from_rev`, `to_rev`, `title`).
        conn.execute(
            "INSERT INTO proj_ecos (eco_id, company, part_id, from_rev, to_rev, title, status,
                process_kind, before_file_id, after_file_id, payload_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            rusqlite::params![
                "ECO-LEGACY-1",
                "US01",
                "BRACKET-01",
                "A",
                "B",
                "Widen mounting slot",
                "implemented",
                Some("subtractive"),
                Some("FILE-1"),
                Some("FILE-2"),
                r#"{"change_summary":"Widen slot 0.5mm for clearance","effective_date":"2026-06-15","bom_changes":[{"action":"update_qty","component_part_id":"BOLT-M6","new_qty":"4","unit":"EA"}],"held_work_orders":["WO-1001"]}"#,
                "2026-06-01T00:00:00Z",
            ],
        )
        .expect("insert legacy eco");

        let ecos = MasterStore::list_ecos(&conn, "US01").expect("tolerant list_ecos");
        assert_eq!(ecos.len(), 1);
        let eco = &ecos[0];
        assert_eq!(eco.eco_id, "ECO-LEGACY-1");
        assert_eq!(eco.company.as_str(), "US01");
        assert_eq!(eco.part_id.as_str(), "BRACKET-01");
        assert_eq!(eco.from_rev.as_str(), "A");
        assert_eq!(eco.to_rev.as_str(), "B");
        assert_eq!(eco.title, "Widen mounting slot");
        assert_eq!(eco.status, "implemented");
        assert_eq!(eco.reason.as_deref(), Some("Widen slot 0.5mm for clearance"));
        assert_eq!(
            eco.effective_date,
            NaiveDate::from_ymd_opt(2026, 6, 15)
        );
        assert_eq!(eco.held_work_orders, vec!["WO-1001".to_string()]);
        assert_eq!(eco.bom_changes.len(), 1);
        assert_eq!(eco.bom_changes[0].part_id.as_str(), "BOLT-M6");
    }
}

#[allow(clippy::too_many_arguments)]
fn synthesize_eco_record_from_row(
    eco_id: String,
    company: String,
    part_id: String,
    from_rev: String,
    to_rev: String,
    title: String,
    status: String,
    process_kind: Option<String>,
    before_file_id: Option<String>,
    after_file_id: Option<String>,
    payload_json: &str,
) -> EcoRecord {
    let raw = serde_json::from_str::<JsonValue>(payload_json).unwrap_or(JsonValue::Null);
    let opt_str = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = raw.get(*k).and_then(JsonValue::as_str).map(str::trim)
                && !s.is_empty()
            {
                return Some(s.to_string());
            }
        }
        None
    };
    let opt_date = |key: &str| -> Option<NaiveDate> {
        raw.get(key)
            .and_then(JsonValue::as_str)
            .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
    };
    let str_vec = |key: &str| -> Vec<String> {
        raw.get(key)
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };

    let bom_changes: Vec<EcoBomChangeRecord> = raw
        .get("bom_changes")
        .or_else(|| raw.get("changes"))
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    if let Ok(rec) = serde_json::from_value::<EcoBomChangeRecord>(item.clone()) {
                        return Some(rec);
                    }
                    let pid = item
                        .get("part_id")
                        .or_else(|| item.get("component_part_id"))
                        .or_else(|| item.get("component_item_id"))
                        .and_then(JsonValue::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let action = item
                        .get("action")
                        .and_then(JsonValue::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("change_qty")
                        .to_string();
                    let replacement_part_id = item
                        .get("replacement_part_id")
                        .or_else(|| item.get("new_part_id"))
                        .and_then(JsonValue::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PartId::new);
                    let qty_per = item
                        .get("qty_per")
                        .or_else(|| item.get("new_qty"))
                        .or_else(|| item.get("quantity"))
                        .and_then(|v| match v {
                            JsonValue::String(s) => s.trim().parse::<Decimal>().ok(),
                            JsonValue::Number(n) => n.to_string().parse::<Decimal>().ok(),
                            _ => None,
                        });
                    let unit = item
                        .get("unit")
                        .and_then(JsonValue::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .and_then(|s| Unit::parse(s).ok());
                    let note = item
                        .get("note")
                        .and_then(JsonValue::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    Some(EcoBomChangeRecord {
                        action,
                        part_id: PartId::new(pid),
                        replacement_part_id,
                        qty_per,
                        unit,
                        note,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let routing_changes: Vec<EcoRoutingChangeRecord> = raw
        .get("routing_changes")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    EcoRecord {
        eco_id,
        company: CompanyCode::new(company),
        part_id: PartId::new(part_id),
        from_rev: Revision::new(from_rev),
        to_rev: Revision::new(to_rev),
        title: if title.trim().is_empty() {
            opt_str(&["title"]).unwrap_or_else(|| "Engineering Change Order".to_string())
        } else {
            title
        },
        reason: opt_str(&["reason", "description", "change_summary"]),
        status: if status.trim().is_empty() {
            "draft".to_string()
        } else {
            status
        },
        process_kind: process_kind.or_else(|| opt_str(&["process_kind"])),
        before_file_id: before_file_id.or_else(|| opt_str(&["before_file_id"])),
        after_file_id: after_file_id.or_else(|| opt_str(&["after_file_id"])),
        affected_op_seq: raw
            .get("affected_op_seq")
            .and_then(JsonValue::as_u64)
            .map(|v| v as u32),
        held_work_orders: str_vec("held_work_orders"),
        stale_nc_programs: str_vec("stale_nc_programs"),
        bom_changes,
        effective_date: opt_date("effective_date"),
        routing_changes,
        sales_order_id: opt_str(&["sales_order_id"]),
        customer_id: opt_str(&["customer_id"]),
        wbs_id: opt_str(&["wbs_id"]).map(WbsId::new),
        source_ncr_id: opt_str(&["source_ncr_id"]),
        source_capa_id: opt_str(&["source_capa_id"]),
        workflow_id: opt_str(&["workflow_id"]),
        lane: opt_str(&["lane"]),
        priority: opt_str(&["priority"]),
        assignee: opt_str(&["assignee"]),
        due_date: opt_date("due_date"),
        external_issue_key: opt_str(&["external_issue_key"]),
        drafted_by: opt_str(&["drafted_by"]),
        rejected_reason: opt_str(&["rejected_reason"]),
        changes_requested_note: opt_str(&["changes_requested_note"]),
        created_at: opt_str(&["created_at"]),
    }
}

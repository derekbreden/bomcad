//! Strictly read-only Books, Master Data (all 21 entities), and Pending Proposal MCP tools:
//! - `books_summary`
//! - `books_statements`
//! - `books_dimension_pnl`
//! - `books_stock`
//! - `books_invoices`
//! - `books_bills`
//! - `books_bank_lines`
//! - `books_1099`
//! - `books_job_profitability`
//! - `master_search`
//! - `proposals_list`
//!
//! Supports both a Bomcad tenant directory (`workspace.sqlite` + `books_vaults/<company>/`)
//! and a standalone Books company directory (`vault.json` + `server.sqlite`) cleanly without
//! mutating files on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use bomcad_books::{
    AccountingBasis, BooksWorkspace, DEFAULT_CREW_HOURLY_RATE, DEFAULT_SERVICE_MILEAGE_RATE,
    compute_1099_summary, dimension_profit_and_loss, financial_statements,
    job_profitability_report, job_profitability_report_with_rates, list_customer_invoices,
    list_payee_rules, list_recurring_routes, list_statement_lines, list_stock,
    list_vendor_bills, load_accounts_catalog, owner_dashboard, suggest_statement_categorizations,
};
use bomcad_erp_core::contracts::{DeepLink, WorkspaceArea};
use bomcad_erp_core::{CompanyCode, ErpError, EventFilter, EventStore, Unit};
use bomcad_ledger::{InventoryClass, StockLedger, UnifiedStockPositionView};
use bomcad_master::{
    BusinessProfile, CompanyRecord, EntityKind, ListQuery, MasterStore, QuoteEstimateRecord,
};
use bomcad_mcp::ToolResult;
use bomcad_platform_db::{ProposalRow, TENANT_DB_FILENAME, TenantDb};
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::{Out, Tools};

pub(crate) fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}

pub(crate) fn sanitize_company_dir_name(code: &str) -> String {
    let clean: String = code
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

pub(crate) fn opt_str<'a>(arguments: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn req_str<'a>(arguments: &'a Map<String, Value>, key: &str) -> Out<&'a str> {
    opt_str(arguments, key).ok_or_else(|| {
        ToolResult::error(
            format!("missing required `{key}`"),
            format!("Pass a non-empty string for `{key}`."),
        )
    })
}

pub(crate) fn parse_opt_date(
    arguments: &Map<String, Value>,
    key: &str,
) -> Out<Option<NaiveDate>> {
    let Some(raw) = opt_str(arguments, key) else {
        return Ok(None);
    };
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map(Some)
        .map_err(|_| {
            ToolResult::error(
                format!("invalid date for `{key}`: {raw:?}"),
                "Use ISO YYYY-MM-DD format (e.g. \"2026-04-30\").",
            )
        })
}

pub(crate) fn parse_req_date(arguments: &Map<String, Value>, key: &str) -> Out<NaiveDate> {
    parse_opt_date(arguments, key)?.ok_or_else(|| {
        ToolResult::error(
            format!("missing required date `{key}`"),
            "Pass an ISO YYYY-MM-DD date string.",
        )
    })
}

pub(crate) fn parse_decimal_val(val: &Value, label: &str) -> Out<Decimal> {
    let parsed = match val {
        Value::Number(n) => Decimal::from_str(&n.to_string()),
        Value::String(s) => Decimal::from_str(s.trim()),
        _ => {
            return Err(ToolResult::error(
                format!("`{label}` must be a number or numeric string"),
                "Pass a finite decimal number such as 125.50.",
            ));
        }
    };
    parsed.map_err(|e| {
        ToolResult::error(
            format!("invalid decimal for `{label}`: {e}"),
            "Pass a finite base-10 decimal number.",
        )
    })
}

pub(crate) fn parse_opt_decimal(
    arguments: &Map<String, Value>,
    key: &str,
) -> Out<Option<Decimal>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => parse_decimal_val(v, key).map(Some),
    }
}

pub(crate) fn parse_basis(arguments: &Map<String, Value>) -> Out<AccountingBasis> {
    match opt_str(arguments, "basis")
        .unwrap_or("accrual")
        .to_ascii_lowercase()
        .as_str()
    {
        "accrual" => Ok(AccountingBasis::Accrual),
        "cash" => Ok(AccountingBasis::Cash),
        other => Err(ToolResult::error(
            format!("invalid accounting basis `{other}`"),
            "Pass \"accrual\" or \"cash\".",
        )),
    }
}

/// Formats a [`DeepLink`] with both canonical (`web_path`, `direct_uri`) and
/// agent-convenience (`web_route`, `bomcad_uri`) keys.
pub(crate) fn deep_link_json(link: &DeepLink) -> Value {
    json!({
        "area": link.area,
        "scope": link.scope,
        "route": link.route,
        "params": link.params,
        "web_path": link.web_path,
        "direct_uri": link.direct_uri,
        "web_route": link.web_path,
        "bomcad_uri": link.direct_uri,
    })
}

pub(crate) fn is_missing_master_table(err: &ErpError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("no such table: master_entities") || msg.contains("no such table: master_accounts")
}

/// Resolves the caller-supplied absolute workspace / tenant / Books vault directory and checks
/// [`Folders`] access permissions.
pub(crate) fn resolve_root_dir(tools: &Tools, arguments: &Map<String, Value>) -> Out<PathBuf> {
    let raw = opt_str(arguments, "vault_path")
        .or_else(|| opt_str(arguments, "tenant_dir"))
        .or_else(|| opt_str(arguments, "workspace"))
        .ok_or_else(|| {
            ToolResult::error(
                "missing directory path (`tenant_dir`, `vault_path`, or `workspace`)",
                "Pass an absolute path to a Bomcad tenant directory (containing workspace.sqlite / books_vaults/) or a standalone Books company directory (containing vault.json + server.sqlite).",
            )
        })?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("path must be absolute, not {raw:?}"),
            "Pass the full absolute path to the tenant or Books company directory.",
        ));
    }
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {raw}."), next))?;
    if !path.is_dir() {
        return Err(ToolResult::error(
            format!("{raw} is not a folder"),
            "Pass an existing Bomcad tenant directory or standalone Books company vault directory.",
        ));
    }
    Ok(path)
}

fn is_standalone_books_vault(dir: &Path) -> bool {
    dir.join("vault.json").is_file() && dir.join("server.sqlite").is_file()
}

fn find_books_vault_under_tenant(
    tenant_dir: &Path,
    requested_company: Option<&str>,
) -> Out<Option<PathBuf>> {
    let vaults_root = tenant_dir.join("books_vaults");
    if !vaults_root.is_dir() {
        return Ok(None);
    }

    if let Some(co) = requested_company {
        let sanitized = sanitize_company_dir_name(co);
        let direct = vaults_root.join(&sanitized);
        if is_standalone_books_vault(&direct) {
            return Ok(Some(direct));
        }
        // Fallback case-insensitive match across subdirectories or vault.json company_code.
        if let Ok(entries) = std::fs::read_dir(&vaults_root) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !is_standalone_books_vault(&p) {
                    continue;
                }
                if entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(co)
                {
                    return Ok(Some(p));
                }
                if let Ok(ws) = BooksWorkspace::open(&p)
                    && ws.company().as_str().eq_ignore_ascii_case(co)
                {
                    return Ok(Some(p));
                }
            }
        }
        return Err(ToolResult::error(
            format!("no Books vault found for company '{co}' under {}", vaults_root.display()),
            "Pass a valid `company` code matching an existing vault under books_vaults/, or pass `vault_path` directly.",
        ));
    }

    // No explicit company requested: check TenantDb's primary company first, then enumerate vaults.
    let db_path = tenant_dir.join(TENANT_DB_FILENAME);
    if db_path.is_file()
        && let Ok(db) = TenantDb::open(&db_path)
        && let Some(co) = infer_primary_company_from_db(&db)
    {
        let candidate = vaults_root.join(sanitize_company_dir_name(co.as_str()));
        if is_standalone_books_vault(&candidate) {
            return Ok(Some(candidate));
        }
    }

    let mut found: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&vaults_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if is_standalone_books_vault(&p) {
                found.push(p);
            }
        }
    }
    found.sort();
    match found.len() {
        0 => Ok(None),
        1 => Ok(Some(found.remove(0))),
        _ => Ok(Some(found.remove(0))),
    }
}

pub(crate) fn infer_primary_company_from_db(db: &TenantDb) -> Option<CompanyCode> {
    if let Ok(companies) = db.with_reader(|conn| {
        match MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(10),
                ..Default::default()
            },
        ) {
            Ok(page) => Ok(page
                .items
                .into_iter()
                .map(|c| c.data.company_code)
                .collect::<Vec<_>>()),
            Err(err) if is_missing_master_table(&err) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }) && let Some(first) = companies.into_iter().next()
    {
        return Some(first);
    }

    if let Ok(known) = db.known_companies()
        && let Some(first) = known.into_iter().next()
    {
        return Some(first);
    }

    None
}

pub(crate) struct ResolvedBooks {
    pub ws: BooksWorkspace,
    pub company: CompanyCode,
    pub source_mode: &'static str,
}

/// Checks whether `workspace.sqlite` already holds live non-proposal domain events (journals,
/// invoices, bills, stock, remnants, bank statements, etc.) for `company`.
pub(crate) fn has_tenant_domain_events(db: &TenantDb, company: &CompanyCode) -> bool {
    db.query(&EventFilter {
        company: Some(company.clone()),
        ..Default::default()
    })
    .map(|events| events.iter().any(|ev| ev.aggregate_type != "proposal"))
    .unwrap_or(false)
}

/// Resolves the [`BusinessProfile`] for `company` from `MasterStore` or `TenantDb` metadata.
pub(crate) fn resolve_business_profile_from_db(
    db: &TenantDb,
    company: &CompanyCode,
) -> Option<BusinessProfile> {
    let from_master = db
        .with_reader(|conn| {
            match MasterStore::get::<CompanyRecord>(conn, company.as_str()) {
                Ok(rec) => Ok(rec.map(|s| s.data.business_profile)),
                Err(err) if is_missing_master_table(&err) => Ok(None),
                Err(err) => Err(err),
            }
        })
        .ok()
        .flatten();
    from_master.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    })
}

/// Mounts a canonical v2 [`BooksWorkspace`] directly onto `db` (`workspace.sqlite`) with zero
/// shadow `books_vaults/<company>/server.sqlite`.
pub(crate) fn open_tenant_books_workspace(
    db: Arc<TenantDb>,
    tenant_root: &Path,
    company: &CompanyCode,
) -> Out<BooksWorkspace> {
    let profile = resolve_business_profile_from_db(&db, company);
    let attachments_dir = tenant_root.join("attachments");
    BooksWorkspace::open_on_tenant_db(db, company.clone(), attachments_dir, profile).map_err(|e| {
        ToolResult::error(
            format!(
                "could not mount BooksWorkspace on TenantDb at {}: {e}",
                tenant_root.display()
            ),
            "Ensure workspace.sqlite is healthy and writable.",
        )
    })
}

/// Resolves and opens a [`BooksWorkspace`] from a standalone Books directory, a canonical v2
/// tenant directory (`workspace.sqlite` via [`BooksWorkspace::open_on_tenant_db`]), or a legacy
/// `books_vaults/<company>/` directory.
pub(crate) fn resolve_books_workspace(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ResolvedBooks> {
    let root = resolve_root_dir(tools, arguments)?;
    let requested_company = opt_str(arguments, "company");

    if is_standalone_books_vault(&root) {
        let ws = BooksWorkspace::open(&root).map_err(|e| {
            ToolResult::error(
                format!("could not open Books vault at {}: {e}", root.display()),
                "Verify vault.json and server.sqlite are intact.",
            )
        })?;
        let company = ws.company().clone();
        if let Some(req) = requested_company
            && !company.as_str().eq_ignore_ascii_case(req)
        {
            return Err(ToolResult::error(
                format!(
                    "Books vault at {} belongs to company '{}', not '{req}'",
                    root.display(),
                    company.as_str()
                ),
                "Omit `company` or pass the vault's matching company code.",
            ));
        }
        return Ok(ResolvedBooks {
            ws,
            company,
            source_mode: "standalone_books_vault",
        });
    }

    let db_path = root.join(TENANT_DB_FILENAME);
    if db_path.is_file() {
        let db = Arc::new(TenantDb::open(&db_path).map_err(|e| {
            ToolResult::error(
                format!("could not open TenantDb {}: {e}", db_path.display()),
                "Ensure workspace.sqlite is readable and not a symlink.",
            )
        })?);

        let company = requested_company
            .map(CompanyCode::new)
            .or_else(|| infer_primary_company_from_db(&db))
            .unwrap_or_else(|| CompanyCode::new("US01"));

        // Prefer canonical single-DB v2 TenantDb whenever it already holds domain events OR no
        // legacy `books_vaults/<co>/server.sqlite` shadow vault exists. Fall back to legacy
        // `books_vaults/<co>/` ONLY when a legacy fixture has 0 accounting events in workspace.sqlite.
        let legacy_vault = find_books_vault_under_tenant(&root, requested_company)
            .ok()
            .flatten();
        if let Some(vault_dir) = legacy_vault
            && !has_tenant_domain_events(&db, &company)
        {
            let ws = BooksWorkspace::open(&vault_dir).map_err(|e| {
                ToolResult::error(
                    format!("could not open tenant Books vault {}: {e}", vault_dir.display()),
                    "Verify the company's Books vault under books_vaults/ is intact.",
                )
            })?;
            let vault_company = ws.company().clone();
            return Ok(ResolvedBooks {
                ws,
                company: vault_company,
                source_mode: "tenant_books_vault",
            });
        }

        let ws = open_tenant_books_workspace(db, &root, &company)?;
        return Ok(ResolvedBooks {
            ws,
            company,
            source_mode: "tenant_db",
        });
    }

    if let Some(vault_dir) = find_books_vault_under_tenant(&root, requested_company)? {
        let ws = BooksWorkspace::open(&vault_dir).map_err(|e| {
            ToolResult::error(
                format!("could not open tenant Books vault {}: {e}", vault_dir.display()),
                "Verify the company's Books vault under books_vaults/ is intact.",
            )
        })?;
        let company = ws.company().clone();
        return Ok(ResolvedBooks {
            ws,
            company,
            source_mode: "tenant_books_vault",
        });
    }

    Err(ToolResult::error(
        format!(
            "no workspace.sqlite or Books company vault found at {}",
            root.display()
        ),
        "Pass `tenant_dir` pointing to a Bomcad v2 tenant folder containing workspace.sqlite, or `vault_path` pointing to a standalone Books company directory.",
    ))
}

/// Locates an existing `workspace.sqlite` for read-only TenantDb queries WITHOUT creating files on disk.
pub(crate) struct ResolvedTenantRead {
    pub db: Option<Arc<TenantDb>>,
    pub tenant_root: PathBuf,
    pub default_company: Option<CompanyCode>,
    pub tenant_slug: String,
    pub source_mode: &'static str,
}

pub(crate) fn resolve_tenant_db_read(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ResolvedTenantRead> {
    let root = resolve_root_dir(tools, arguments)?;
    let requested_company = opt_str(arguments, "company").map(CompanyCode::new);

    let direct_db = root.join(TENANT_DB_FILENAME);
    if direct_db.is_file() {
        let db = Arc::new(TenantDb::open(&direct_db).map_err(|e| {
            ToolResult::error(
                format!("could not open TenantDb {}: {e}", direct_db.display()),
                "Ensure workspace.sqlite is readable and not a symlink.",
            )
        })?);
        let slug = db
            .health_stats()
            .ok()
            .and_then(|s| s.tenant_slug)
            .unwrap_or_else(|| dir_slug(&root));
        let default_company = requested_company.or_else(|| infer_primary_company_from_db(&db));
        return Ok(ResolvedTenantRead {
            db: Some(db),
            tenant_root: root,
            default_company,
            tenant_slug: slug,
            source_mode: "tenant_db",
        });
    }

    // If caller passed `<tenant_dir>/books_vaults/<company>/`, check parent `<tenant_dir>/workspace.sqlite`.
    if let Some(books_vaults_dir) = root.parent()
        && books_vaults_dir.file_name().and_then(|n| n.to_str()) == Some("books_vaults")
        && let Some(tenant_root) = books_vaults_dir.parent()
    {
        let parent_db = tenant_root.join(TENANT_DB_FILENAME);
        if parent_db.is_file() && tools.folders.check(tenant_root).is_ok() {
            let db = Arc::new(TenantDb::open(&parent_db).map_err(|e| {
                ToolResult::error(
                    format!("could not open parent TenantDb {}: {e}", parent_db.display()),
                    "Ensure the tenant's workspace.sqlite is readable.",
                )
            })?);
            let slug = db
                .health_stats()
                .ok()
                .and_then(|s| s.tenant_slug)
                .unwrap_or_else(|| dir_slug(tenant_root));
            let vault_company = BooksWorkspace::open(&root).ok().map(|w| w.company().clone());
            let default_company = requested_company
                .or(vault_company)
                .or_else(|| infer_primary_company_from_db(&db));
            return Ok(ResolvedTenantRead {
                db: Some(db),
                tenant_root: tenant_root.to_path_buf(),
                default_company,
                tenant_slug: slug,
                source_mode: "parent_tenant_db",
            });
        }
    }

    // Standalone Books directory without a `workspace.sqlite` yet: stay strictly read-only!
    if is_standalone_books_vault(&root) {
        let ws = BooksWorkspace::open(&root).map_err(|e| {
            ToolResult::error(
                format!("could not open Books vault {}: {e}", root.display()),
                "Verify vault.json and server.sqlite are intact.",
            )
        })?;
        return Ok(ResolvedTenantRead {
            db: None,
            tenant_root: root.clone(),
            default_company: requested_company.or_else(|| Some(ws.company().clone())),
            tenant_slug: dir_slug(&root),
            source_mode: "standalone_books_vault_without_tenant_db",
        });
    }

    Err(ToolResult::error(
        format!(
            "no workspace.sqlite (or Books vault.json) found under {}",
            root.display()
        ),
        "Pass `tenant_dir` pointing to a Bomcad tenant folder containing workspace.sqlite.",
    ))
}

/// Strictly read-only helper that requires an existing `workspace.sqlite` (NEVER creating files
/// on disk) and mounts a live `BooksWorkspace` directly over `TenantDb` (`open_on_tenant_db`).
pub(crate) fn require_live_tenant_db_read(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ResolvedTenantStage> {
    let read = resolve_tenant_db_read(tools, arguments)?;
    let db = read.db.ok_or_else(|| {
        ToolResult::error(
            format!("no workspace.sqlite found at {}", read.tenant_root.display()),
            "Pass `tenant_dir` pointing to a Bomcad v2 tenant directory containing workspace.sqlite.",
        )
    })?;
    let company = opt_str(arguments, "company")
        .map(CompanyCode::new)
        .or(read.default_company)
        .unwrap_or_else(|| CompanyCode::new("US01"));
    let books_ws = open_tenant_books_workspace(Arc::clone(&db), &read.tenant_root, &company).ok();
    Ok(ResolvedTenantStage {
        db,
        company,
        tenant_slug: read.tenant_slug,
        books_ws,
    })
}

/// Locates or initializes `workspace.sqlite` for staging `proposal.created` events into
/// `TenantDb` (`proj_proposals`), mounting [`BooksWorkspace::open_on_tenant_db`] directly
/// onto the canonical `Arc<TenantDb>` with zero shadow `books_vaults/<co>/server.sqlite`.
pub(crate) struct ResolvedTenantStage {
    pub db: Arc<TenantDb>,
    pub company: CompanyCode,
    pub tenant_slug: String,
    pub books_ws: Option<BooksWorkspace>,
}

pub(crate) fn resolve_tenant_db_stage(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ResolvedTenantStage> {
    let root = resolve_root_dir(tools, arguments)?;
    let requested_company = opt_str(arguments, "company");

    // 1. Determine the TenantDb directory (preferring parent tenant dir if inside books_vaults/<co>).
    let (tenant_root, direct_books_ws) = if is_standalone_books_vault(&root) {
        let ws = BooksWorkspace::open(&root).ok();
        let parent_tenant = root
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("books_vaults"))
            .and_then(Path::parent)
            .filter(|t| t.join(TENANT_DB_FILENAME).is_file() && tools.folders.check(t).is_ok());
        match parent_tenant {
            Some(t) => (t.to_path_buf(), ws),
            None => (root.clone(), ws),
        }
    } else {
        (root.clone(), None)
    };

    let db_path = tenant_root.join(TENANT_DB_FILENAME);
    let db = Arc::new(TenantDb::open(&db_path).map_err(|e| {
        ToolResult::error(
            format!("could not open TenantDb at {}: {e}", db_path.display()),
            "Ensure the tenant directory is writable and workspace.sqlite is not a symlink.",
        )
    })?);

    let tenant_slug = db
        .health_stats()
        .ok()
        .and_then(|s| s.tenant_slug)
        .unwrap_or_else(|| dir_slug(&tenant_root));

    // 2. Resolve company code deterministically.
    let company = requested_company
        .map(CompanyCode::new)
        .or_else(|| direct_books_ws.as_ref().map(|w| w.company().clone()))
        .or_else(|| infer_primary_company_from_db(&db))
        .unwrap_or_else(|| CompanyCode::new("US01"));

    // 3. Mount BooksWorkspace directly on `db` (`open_on_tenant_db`), preserving read-only
    //    compatibility with legacy `books_vaults/<co>/` fixtures that have 0 events in TenantDb.
    let books_ws = if let Some(ws) = direct_books_ws {
        Some(ws)
    } else {
        let legacy_dir = find_books_vault_under_tenant(&tenant_root, Some(company.as_str()))
            .ok()
            .flatten()
            .or_else(|| {
                find_books_vault_under_tenant(&tenant_root, None)
                    .ok()
                    .flatten()
            });
        if let Some(dir) = legacy_dir
            && !has_tenant_domain_events(&db, &company)
        {
            BooksWorkspace::open(&dir).ok()
        } else {
            open_tenant_books_workspace(Arc::clone(&db), &tenant_root, &company).ok()
        }
    };

    Ok(ResolvedTenantStage {
        db,
        company,
        tenant_slug,
        books_ws,
    })
}

fn dir_slug(dir: &Path) -> String {
    dir.file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_company_dir_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string())
}

// ============================================================================
// 1. books_summary
// ============================================================================

/// `books_summary`: Company profile, cash balance, AR/AP aging summary, uncategorized bank lines,
/// and open period status.
pub(crate) fn books_summary(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let as_of = parse_opt_date(arguments, "as_of")?.unwrap_or_else(today_utc);
    let dash = owner_dashboard(&resolved.ws, as_of).map_err(|e| {
        ToolResult::error(
            format!("failed computing Books summary: {e}"),
            "Check the company's Books vault integrity.",
        )
    })?;

    let mut ar_aging: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut ar_open_count = 0usize;
    for inv in &dash.customer_invoices.invoices {
        if inv.open_amount > Decimal::ZERO {
            ar_open_count += 1;
            let key = serde_json::to_value(inv.aging_bucket)
                .ok()
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| format!("{:?}", inv.aging_bucket));
            *ar_aging.entry(key).or_insert(Decimal::ZERO) += inv.open_amount;
        }
    }

    let mut ap_aging: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut ap_open_count = 0usize;
    for bill in &dash.vendor_bills.bills {
        if bill.open_amount > Decimal::ZERO {
            ap_open_count += 1;
            let key = serde_json::to_value(bill.aging_bucket)
                .ok()
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| format!("{:?}", bill.aging_bucket));
            *ap_aging.entry(key).or_insert(Decimal::ZERO) += bill.open_amount;
        }
    }

    let ar_aging_str: BTreeMap<String, String> = ar_aging
        .into_iter()
        .map(|(k, v)| (k, format!("{:.2}", v)))
        .collect();
    let ap_aging_str: BTreeMap<String, String> = ap_aging
        .into_iter()
        .map(|(k, v)| (k, format!("{:.2}", v)))
        .collect();

    let uncategorized: Vec<Value> = dash
        .unmatched_statement_lines
        .iter()
        .take(25)
        .map(|l| {
            json!({
                "line_id": l.line_id,
                "account_code": l.account_code.as_str(),
                "date": l.date.to_string(),
                "description": l.description,
                "amount": l.amount.to_string(),
                "status": l.status,
            })
        })
        .collect();

    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/overview",
        BTreeMap::from([("as_of".to_string(), as_of.to_string())]),
    );

    Ok(ToolResult::Json(json!({
        "source_mode": resolved.source_mode,
        "as_of": as_of.to_string(),
        "company_profile": {
            "company_code": dash.vault.meta.company_code.as_str(),
            "legal_name": dash.vault.meta.legal_name,
            "currency": dash.vault.meta.currency,
            "fiscal_year_start_month": dash.vault.meta.fiscal_year_start_month,
            "country_iso2": dash.vault.meta.country_iso2,
            "event_count": dash.vault.event_count,
            "attachment_count": dash.vault.attachment_count,
        },
        "cash_balance": {
            "total_bank_cash": dash.statements.cash_flow.gl_total_bank_cash.to_string(),
            "checking_balance": dash.statements.checking_balance.to_string(),
            "credit_card_balance": dash.statements.card_balance.to_string(),
            "processor_clearing_balance": dash.statements.processor_balance.to_string(),
            "bank_accounts": dash.statements.cash_flow.bank_account_balances,
            "reconciles_to_gl": dash.statements.cash_flow.reconciles_to_gl,
        },
        "ar_summary": {
            "total_open": dash.customer_invoices.total_open_invoices.to_string(),
            "total_overdue": dash.customer_invoices.total_overdue_invoices.to_string(),
            "gl_ar_balance": dash.customer_invoices.gl_ar_balance.to_string(),
            "reconciles_to_gl": dash.customer_invoices.reconciles_to_gl,
            "open_invoice_count": ar_open_count,
            "total_invoice_count": dash.customer_invoices.invoices.len(),
            "aging_buckets": ar_aging_str,
        },
        "ap_summary": {
            "total_open": dash.vendor_bills.total_open_bills.to_string(),
            "total_overdue": dash.vendor_bills.total_overdue_bills.to_string(),
            "gl_ap_balance": dash.vendor_bills.gl_ap_balance.to_string(),
            "reconciles_to_gl": dash.vendor_bills.reconciles_to_gl,
            "open_bill_count": ap_open_count,
            "total_bill_count": dash.vendor_bills.bills.len(),
            "aging_buckets": ap_aging_str,
        },
        "uncategorized_bank_lines_count": dash.unmatched_statement_lines.len(),
        "uncategorized_bank_lines": uncategorized,
        "receipts_inbox_count": dash.receipts_inbox.len(),
        "open_period_status": {
            "period": format!("{:04}-{:02}", as_of.year(), as_of.month()),
            "status": dash.period_status,
            "ledger_imbalance": dash.statements.ledger_imbalance.to_string(),
            "trial_balance_balanced": dash.statements.ledger_imbalance.is_zero(),
        },
        "review_alerts": dash.review_alerts,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 2. books_statements
// ============================================================================

/// `books_statements`: Real dual-basis (`cash` | `accrual`) P&L, full expanded Balance Sheet,
/// Cash Flow, and Trial Balance for a date range.
pub(crate) fn books_statements(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let to = parse_opt_date(arguments, "to")?.unwrap_or_else(today_utc);
    let from = parse_opt_date(arguments, "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
    if to < from {
        return Err(ToolResult::error(
            format!("end date {to} precedes start date {from}"),
            "Pass `to` on or after `from`.",
        ));
    }
    let basis = parse_basis(arguments)?;
    let stmt = financial_statements(&resolved.ws, from, to, basis).map_err(|e| {
        ToolResult::error(
            format!("failed computing financial statements: {e}"),
            "Verify the date range and Books vault state.",
        )
    })?;

    let basis_str = match basis {
        AccountingBasis::Cash => "cash",
        AccountingBasis::Accrual => "accrual",
    };
    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/reports/statements",
        BTreeMap::from([
            ("from".to_string(), from.to_string()),
            ("to".to_string(), to.to_string()),
            ("basis".to_string(), basis_str.to_string()),
        ]),
    );

    let mut payload = serde_json::to_value(&stmt).map_err(|e| {
        ToolResult::error(
            format!("failed serializing financial statements: {e}"),
            "Retry the call.",
        )
    })?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("company".to_string(), json!(resolved.company.as_str()));
        obj.insert("source_mode".to_string(), json!(resolved.source_mode));
        obj.insert("deep_link".to_string(), deep_link_json(&link));
    }
    Ok(ToolResult::Json(payload))
}

// ============================================================================
// 3. books_dimension_pnl
// ============================================================================

/// `books_dimension_pnl`: Enterprise / Job / Property / Cost-Center P&L.
pub(crate) fn books_dimension_pnl(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let dimension_key = req_str(arguments, "dimension_key")?;
    let to = parse_opt_date(arguments, "to")?.unwrap_or_else(today_utc);
    let from = parse_opt_date(arguments, "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
    if to < from {
        return Err(ToolResult::error(
            format!("end date {to} precedes start date {from}"),
            "Pass `to` on or after `from`.",
        ));
    }
    let basis = parse_basis(arguments)?;

    let report =
        dimension_profit_and_loss(&resolved.ws, from, to, basis, dimension_key).map_err(|e| {
            ToolResult::error(
                format!("failed computing dimension P&L for '{dimension_key}': {e}"),
                "Use a valid dimension key such as \"enterprise\", \"job_id\", \"property_id\", \"cost_center\", \"class\", \"field_tract\", \"crew_id\", or \"wbs\".",
            )
        })?;

    let basis_str = match basis {
        AccountingBasis::Cash => "cash",
        AccountingBasis::Accrual => "accrual",
    };
    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/reports/dimension-pnl",
        BTreeMap::from([
            ("dimension".to_string(), dimension_key.to_string()),
            ("from".to_string(), from.to_string()),
            ("to".to_string(), to.to_string()),
            ("basis".to_string(), basis_str.to_string()),
        ]),
    );

    let mut payload = serde_json::to_value(&report).map_err(|e| {
        ToolResult::error(
            format!("failed serializing dimension P&L: {e}"),
            "Retry the call.",
        )
    })?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("source_mode".to_string(), json!(resolved.source_mode));
        obj.insert("deep_link".to_string(), deep_link_json(&link));
    }
    Ok(ToolResult::Json(payload))
}

// ============================================================================
// 4. books_stock
// ============================================================================

/// `books_stock`: Live FIFO stock & real `StockLedger::unified_stock_positions()` (incl. `RemnantLedger`).
pub(crate) fn books_stock(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let as_of = parse_opt_date(arguments, "as_of")?.unwrap_or(NaiveDate::MAX);
    let report = list_stock(&resolved.ws, as_of).map_err(|e| {
        ToolResult::error(
            format!("failed reading live FIFO stock: {e}"),
            "Check the Books vault stock ledger.",
        )
    })?;

    let ledger = StockLedger::project(resolved.ws.store(), &resolved.company).map_err(|e| {
        ToolResult::error(
            format!("failed projecting unified StockLedger: {e}"),
            "Check the company's event store.",
        )
    })?;

    let part_filter = opt_str(arguments, "part_id");
    let matches_part = |pid: &str| {
        part_filter.is_none_or(|f| {
            pid.eq_ignore_ascii_case(f)
                || pid.to_ascii_lowercase().contains(&f.to_ascii_lowercase())
        })
    };

    let positions: Vec<_> = report
        .positions
        .iter()
        .filter(|p| matches_part(p.part_id.as_str()))
        .cloned()
        .collect();

    let unified_all = ledger.unified_stock_positions();
    let mut unified_positions = Vec::new();
    let mut bar_stock_remnants: Vec<Value> = Vec::new();
    let mut remnant_records: Vec<Value> = Vec::new();
    let mut unit_bar_positions: Vec<Value> = Vec::new();

    for view in &unified_all {
        match view {
            UnifiedStockPositionView::BarRemnant { remnant } => {
                if !matches_part(remnant.part_id.as_str()) {
                    continue;
                }
                let rem_json = json!({
                    "source": "remnant_ledger",
                    "remnant_id": remnant.remnant_id,
                    "part_id": remnant.part_id.as_str(),
                    "plant": remnant.plant.as_str(),
                    "rack_location": remnant.rack_location,
                    "alloy": remnant.alloy,
                    "cross_section": remnant.cross_section,
                    "heat_number": remnant.heat_number,
                    "lot_id": remnant.lot_id.as_ref().map(|l| l.as_str()),
                    "dfars_melt_country": remnant.dfars_melt_country,
                    "dfars_compliant": remnant.is_dfars_compliant(),
                    "mtr_attachment_id": remnant.mtr_attachment_id,
                    "original_length_in": remnant.original_length_in.to_string(),
                    "remaining_length_in": remnant.remaining_length_in.to_string(),
                    "on_hand": remnant.remaining_length_in.to_string(),
                    "unit": "in",
                    "unit_cost_per_in": remnant.unit_cost_per_in.to_string(),
                    "total_value": remnant.remaining_value.to_string(),
                    "status": remnant.status,
                });
                bar_stock_remnants.push(rem_json.clone());
                remnant_records.push(rem_json);
                unified_positions.push(serde_json::to_value(view).unwrap_or(Value::Null));
            }
            UnifiedStockPositionView::Standard { position, .. } => {
                if !matches_part(position.key.part_id.as_str()) {
                    continue;
                }
                unified_positions.push(serde_json::to_value(view).unwrap_or(Value::Null));
                // Track standard linear-unit (`in`/`ft`) raw bar stock positions cleanly so
                // legacy `books.po.receive` bar receipts still surface when RemnantLedger is empty.
                if matches!(position.base_unit, Unit::In | Unit::Ft)
                    && matches!(position.inventory_class, InventoryClass::Raw)
                {
                    let val = position.total_value();
                    let avg = if position.on_hand > Decimal::ZERO {
                        Some((val / position.on_hand).round_dp(6).to_string())
                    } else {
                        None
                    };
                    unit_bar_positions.push(json!({
                        "source": "fifo_linear_bar_stock",
                        "part_id": position.key.part_id.as_str(),
                        "inventory_class": format!("{:?}", position.inventory_class),
                        "lot_id": position.key.lot_id.as_ref().map(|l| l.as_str()),
                        "on_hand": position.on_hand.to_string(),
                        "unit": position.base_unit.to_string(),
                        "total_value": val.to_string(),
                        "average_unit_cost": avg,
                    }));
                }
            }
        }
    }

    if bar_stock_remnants.is_empty() && !unit_bar_positions.is_empty() {
        bar_stock_remnants = unit_bar_positions;
    }

    let remnant_raw_value = ledger.remnant_raw_value();
    let total_stock_value = report.total_stock_value;
    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/inventory",
        BTreeMap::new(),
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "source_mode": resolved.source_mode,
        "as_of": if as_of == NaiveDate::MAX { "live".to_string() } else { as_of.to_string() },
        "position_count": positions.len(),
        "positions": positions,
        "unified_position_count": unified_positions.len(),
        "unified_positions": unified_positions,
        "remnant_count": remnant_records.len(),
        "remnants": remnant_records,
        "remnant_raw_value": remnant_raw_value.to_string(),
        "bar_stock_remnants_count": bar_stock_remnants.len(),
        "bar_stock_remnants": bar_stock_remnants,
        "total_units": report.total_units.to_string(),
        "measured_quantities": report.measured_quantities,
        "total_stock_value": total_stock_value.to_string(),
        "total_wip_value": report.total_wip_value.to_string(),
        "gl_inventory_balance": report.gl_inventory_balance.to_string(),
        "reconciles_to_gl": report.reconciles_to_gl,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 5. books_invoices
// ============================================================================

/// `books_invoices`: List customer invoices + estimates/quotes with status, customer, balances.
pub(crate) fn books_invoices(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let as_of = parse_opt_date(arguments, "as_of")?.unwrap_or_else(today_utc);
    let status_filter = opt_str(arguments, "status");
    let customer_filter = opt_str(arguments, "customer_id");
    let include_estimates = arguments
        .get("include_estimates")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let inv_report = list_customer_invoices(&resolved.ws, as_of).map_err(|e| {
        ToolResult::error(
            format!("failed listing customer invoices: {e}"),
            "Check the Books vault AR ledger.",
        )
    })?;

    let filtered_invoices: Vec<_> = inv_report
        .invoices
        .into_iter()
        .filter(|inv| {
            status_filter.is_none_or(|st| inv.status.eq_ignore_ascii_case(st))
                && customer_filter.is_none_or(|c| {
                    inv.customer_id.eq_ignore_ascii_case(c)
                        || inv
                            .customer_name
                            .to_ascii_lowercase()
                            .contains(&c.to_ascii_lowercase())
                })
        })
        .collect();

    let estimates: Vec<QuoteEstimateRecord> = match resolved.ws.tenant_db() {
        Some(db) if include_estimates => db
            .with_reader(|conn| {
                MasterStore::list::<QuoteEstimateRecord>(
                    conn,
                    &ListQuery {
                        company: Some(resolved.company.as_str().to_string()),
                        limit: Some(500),
                        ..Default::default()
                    },
                )
            })
            .map_err(|e| {
                ToolResult::error(
                    format!("failed listing quotes and estimates: {e}"),
                    "Check the company's quotes.",
                )
            })?
            .items
            .into_iter()
            .map(|stored| stored.data)
            .filter(|quote| {
                customer_filter.is_none_or(|c| quote.customer_id.as_str().eq_ignore_ascii_case(c))
            })
            .collect(),
        _ => Vec::new(),
    };

    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/invoices",
        BTreeMap::new(),
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "source_mode": resolved.source_mode,
        "as_of": as_of.to_string(),
        "invoice_count": filtered_invoices.len(),
        "invoices": filtered_invoices,
        "estimate_count": estimates.len(),
        "estimates": estimates,
        "total_open_invoices": inv_report.total_open_invoices.to_string(),
        "total_overdue_invoices": inv_report.total_overdue_invoices.to_string(),
        "gl_ar_balance": inv_report.gl_ar_balance.to_string(),
        "reconciles_to_gl": inv_report.reconciles_to_gl,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 6. books_bills
// ============================================================================

/// `books_bills`: List multi-line vendor bills & open AP.
pub(crate) fn books_bills(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let as_of = parse_opt_date(arguments, "as_of")?.unwrap_or_else(today_utc);
    let status_filter = opt_str(arguments, "status");
    let vendor_filter = opt_str(arguments, "vendor_id");

    let bill_report = list_vendor_bills(&resolved.ws, as_of).map_err(|e| {
        ToolResult::error(
            format!("failed listing vendor bills: {e}"),
            "Check the Books vault AP ledger.",
        )
    })?;

    let filtered_bills: Vec<_> = bill_report
        .bills
        .into_iter()
        .filter(|b| {
            status_filter.is_none_or(|st| b.status.eq_ignore_ascii_case(st))
                && vendor_filter.is_none_or(|v| {
                    b.vendor_id.eq_ignore_ascii_case(v)
                        || b.vendor_name
                            .to_ascii_lowercase()
                            .contains(&v.to_ascii_lowercase())
                })
        })
        .collect();

    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/bills",
        BTreeMap::new(),
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "source_mode": resolved.source_mode,
        "as_of": as_of.to_string(),
        "bill_count": filtered_bills.len(),
        "bills": filtered_bills,
        "total_open_bills": bill_report.total_open_bills.to_string(),
        "total_overdue_bills": bill_report.total_overdue_bills.to_string(),
        "gl_ap_balance": bill_report.gl_ap_balance.to_string(),
        "reconciles_to_gl": bill_report.reconciles_to_gl,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 7. books_bank_lines
// ============================================================================

/// `books_bank_lines`: List imported bank/CC statement lines (matched & unmatched, with payee
/// auto-categorization suggestions).
pub(crate) fn books_bank_lines(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let requested_acct = opt_str(arguments, "account_code");
    let status_filter = opt_str(arguments, "status");
    let include_suggestions = arguments
        .get("include_suggestions")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let catalog = load_accounts_catalog(&resolved.ws).map_err(|e| {
        ToolResult::error(
            format!("failed loading Books chart of accounts: {e}"),
            "Check the Books vault accounts catalog.",
        )
    })?;

    let target_accounts: Vec<String> = if let Some(code) = requested_acct {
        vec![code.to_string()]
    } else {
        catalog
            .values()
            .filter(|a| a.role.is_reconcilable() || a.role.is_cash_like())
            .map(|a| a.code.as_str().to_string())
            .collect()
    };

    let mut all_lines = Vec::new();
    let mut all_suggestions = Vec::new();
    let mut matched_count = 0usize;
    let mut unmatched_count = 0usize;

    for acct in &target_accounts {
        let lines = list_statement_lines(&resolved.ws, acct).map_err(|e| {
            ToolResult::error(
                format!("failed listing bank lines for account '{acct}': {e}"),
                "Verify `account_code` exists in the company's Chart of Accounts.",
            )
        })?;
        for line in lines {
            if line.status == "matched" {
                matched_count += 1;
            } else if line.status == "unmatched" {
                unmatched_count += 1;
            }
            if status_filter.is_none_or(|st| line.status.eq_ignore_ascii_case(st)) {
                all_lines.push(line);
            }
        }
        if include_suggestions {
            let suggs = suggest_statement_categorizations(&resolved.ws, acct).map_err(|e| {
                ToolResult::error(
                    format!("failed computing payee suggestions for account '{acct}': {e}"),
                    "Check payee rules and statement lines.",
                )
            })?;
            all_suggestions.extend(suggs);
        }
    }

    let rules_count = list_payee_rules(&resolved.ws).map(|r| r.len()).unwrap_or(0);
    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/banking",
        requested_acct
            .map(|a| BTreeMap::from([("account".to_string(), a.to_string())]))
            .unwrap_or_default(),
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "source_mode": resolved.source_mode,
        "accounts_scanned": target_accounts,
        "line_count": all_lines.len(),
        "matched_count": matched_count,
        "unmatched_count": unmatched_count,
        "lines": all_lines,
        "suggestions_count": all_suggestions.len(),
        "suggestions": all_suggestions,
        "payee_rules_count": rules_count,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 8. books_1099
// ============================================================================

/// `books_1099`: 1099-NEC / 1099-MISC vendor threshold summary (excluding card/1099-K payments).
pub(crate) fn books_1099(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let tax_year = arguments
        .get("tax_year")
        .and_then(Value::as_i64)
        .and_then(|y| i32::try_from(y).ok())
        .unwrap_or_else(|| today_utc().year());

    let summary = compute_1099_summary(&resolved.ws, tax_year).map_err(|e| {
        ToolResult::error(
            format!("failed computing 1099 summary for {tax_year}: {e}"),
            "Check vendor tax profiles and 1099 payment records.",
        )
    })?;

    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/tax/1099",
        BTreeMap::from([("year".to_string(), tax_year.to_string())]),
    );

    let mut payload = serde_json::to_value(&summary).map_err(|e| {
        ToolResult::error(
            format!("failed serializing 1099 summary: {e}"),
            "Retry the call.",
        )
    })?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("company".to_string(), json!(resolved.company.as_str()));
        obj.insert("source_mode".to_string(), json!(resolved.source_mode));
        obj.insert("deep_link".to_string(), deep_link_json(&link));
    }
    Ok(ToolResult::Json(payload))
}

// ============================================================================
// 9. books_job_profitability
// ============================================================================

/// `books_job_profitability`: Recurring service routes & job profitability P&L.
pub(crate) fn books_job_profitability(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_books_workspace(tools, arguments)?;
    let to = parse_opt_date(arguments, "to")?.unwrap_or_else(today_utc);
    let from = parse_opt_date(arguments, "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), to.month(), 1).unwrap_or(to));
    if to < from {
        return Err(ToolResult::error(
            format!("end date {to} precedes start date {from}"),
            "Pass `to` on or after `from`.",
        ));
    }

    let crew_rate = parse_opt_decimal(arguments, "crew_hourly_rate")?;
    let mile_rate = parse_opt_decimal(arguments, "mileage_rate")?;
    let report = match (crew_rate, mile_rate) {
        (Some(cr), Some(mr)) => {
            job_profitability_report_with_rates(&resolved.ws, from, to, cr, mr)
        }
        (Some(cr), None) => job_profitability_report_with_rates(
            &resolved.ws,
            from,
            to,
            cr,
            DEFAULT_SERVICE_MILEAGE_RATE
                .parse::<Decimal>()
                .unwrap_or_default(),
        ),
        (None, Some(mr)) => job_profitability_report_with_rates(
            &resolved.ws,
            from,
            to,
            DEFAULT_CREW_HOURLY_RATE
                .parse::<Decimal>()
                .unwrap_or_default(),
            mr,
        ),
        (None, None) => job_profitability_report(&resolved.ws, from, to),
    }
    .map_err(|e| {
        ToolResult::error(
            format!("failed computing job profitability: {e}"),
            "Verify the Books vault service routes and visits.",
        )
    })?;

    let routes = list_recurring_routes(&resolved.ws).map_err(|e| {
        ToolResult::error(
            format!("failed listing recurring service routes: {e}"),
            "Check the Books vault service routes.",
        )
    })?;

    let link = DeepLink::new(
        WorkspaceArea::Books,
        resolved.company.as_str(),
        "/service/profitability",
        BTreeMap::from([
            ("from".to_string(), from.to_string()),
            ("to".to_string(), to.to_string()),
        ]),
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "source_mode": resolved.source_mode,
        "from": from.to_string(),
        "to": to.to_string(),
        "profitability": report,
        "recurring_routes_count": routes.len(),
        "recurring_routes": routes,
        "deep_link": deep_link_json(&link),
    })))
}

// ============================================================================
// 10. master_search
// ============================================================================

/// `master_search`: Query all 21 master entities in a tenant's `TenantDb` (`MasterStore`) by
/// kind and search string.
pub(crate) fn master_search(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_read(tools, arguments)?;
    let kind_arg = opt_str(arguments, "kind");
    let company = opt_str(arguments, "company").map(ToOwned::to_owned);
    let search = opt_str(arguments, "search").map(ToOwned::to_owned);
    let code = opt_str(arguments, "code").map(ToOwned::to_owned);
    let status = opt_str(arguments, "status").map(ToOwned::to_owned);
    let parent_id = opt_str(arguments, "parent_id").map(ToOwned::to_owned);
    let include_archived = arguments
        .get("include_archived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(50);
    let offset = arguments
        .get("offset")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);

    let target_kinds: Vec<EntityKind> = match kind_arg {
        None | Some("all") => EntityKind::ALL.to_vec(),
        Some(raw) => {
            let parsed = EntityKind::from_str(raw).map_err(|_| {
                let all_names: Vec<&str> = EntityKind::ALL.iter().map(|k| k.as_str()).collect();
                ToolResult::error(
                    format!("unknown master entity kind '{raw}'"),
                    format!("Use one of: all, {}.", all_names.join(", ")),
                )
            })?;
            vec![parsed]
        }
    };

    let Some(db) = resolved.db else {
        return Ok(ToolResult::Json(json!({
            "tenant_slug": resolved.tenant_slug,
            "source_mode": resolved.source_mode,
            "kind": kind_arg.unwrap_or("all"),
            "total": 0,
            "items": [],
            "counts_by_kind": {},
            "note": "No TenantDb (workspace.sqlite) exists yet in this standalone Books vault directory.",
        })));
    };

    let query = ListQuery {
        company: company.clone(),
        status,
        include_archived,
        parent_id,
        code,
        search,
        limit: Some(limit),
        offset: if target_kinds.len() == 1 { offset } else { 0 },
    };

    let (items, total, counts_by_kind) = db
        .with_reader(|conn| {
            let counts = match MasterStore::count_by_kind(
                conn,
                company.as_deref(),
                include_archived,
            ) {
                Ok(c) => c,
                Err(err) if is_missing_master_table(&err) => BTreeMap::new(),
                Err(err) => return Err(err),
            };

            if target_kinds.len() == 1 {
                let kind = target_kinds[0];
                match MasterStore::list_raw(conn, kind, &query) {
                    Ok(page) => Ok((page.items, page.total, counts)),
                    Err(err) if is_missing_master_table(&err) => Ok((Vec::new(), 0, counts)),
                    Err(err) => Err(err),
                }
            } else {
                let mut combined = Vec::new();
                let mut grand_total = 0u64;
                for kind in &target_kinds {
                    match MasterStore::list_raw(conn, *kind, &query) {
                        Ok(page) => {
                            grand_total += page.total;
                            combined.extend(page.items);
                        }
                        Err(err) if is_missing_master_table(&err) => break,
                        Err(err) => return Err(err),
                    }
                }
                let sliced: Vec<_> = combined.into_iter().skip(offset).take(limit).collect();
                Ok((sliced, grand_total, counts))
            }
        })
        .map_err(|e| {
            ToolResult::error(
                format!("failed querying MasterStore: {e}"),
                "Verify workspace.sqlite is intact.",
            )
        })?;

    let counts_json: BTreeMap<String, u64> = counts_by_kind
        .into_iter()
        .map(|(k, v)| (k.as_str().to_string(), v))
        .collect();

    Ok(ToolResult::Json(json!({
        "tenant_slug": resolved.tenant_slug,
        "source_mode": resolved.source_mode,
        "kind": kind_arg.unwrap_or("all"),
        "supported_kinds_count": EntityKind::ALL.len(),
        "total": total,
        "returned": items.len(),
        "limit": limit,
        "offset": offset,
        "counts_by_kind": counts_json,
        "items": items,
    })))
}

// ============================================================================
// 11. proposals_list
// ============================================================================

/// `proposals_list`: Read pending/verified/approved/rejected/executed proposals from a tenant's
/// `TenantDb` (`proj_proposals`).
pub(crate) fn proposals_list(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_read(tools, arguments)?;
    let requested_company = opt_str(arguments, "company").map(CompanyCode::new);
    let area_filter = opt_str(arguments, "area");
    let status_filter = opt_str(arguments, "status");
    let kind_filter = opt_str(arguments, "kind");
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(100);

    let Some(db) = resolved.db else {
        return Ok(ToolResult::Json(json!({
            "tenant_slug": resolved.tenant_slug,
            "source_mode": resolved.source_mode,
            "count": 0,
            "counts_by_status": {},
            "counts_by_area": {},
            "proposals": [],
            "note": "No TenantDb (workspace.sqlite) exists yet in this standalone Books vault directory.",
        })));
    };

    let companies: Vec<CompanyCode> = if let Some(co) = requested_company {
        vec![co]
    } else {
        let mut set: BTreeSet<CompanyCode> = BTreeSet::new();
        if let Ok(known) = db.known_companies() {
            set.extend(known);
        }
        if let Some(co) = resolved.default_company {
            set.insert(co);
        }
        if set.is_empty() {
            set.insert(CompanyCode::new("US01"));
        }
        set.into_iter().collect()
    };

    let mut rows: Vec<ProposalRow> = Vec::new();
    for co in &companies {
        let co_rows = db.query_proposals(co, status_filter).map_err(|e| {
            ToolResult::error(
                format!("failed reading proj_proposals for '{}': {e}", co.as_str()),
                "Verify workspace.sqlite is readable.",
            )
        })?;
        rows.extend(co_rows);
    }

    rows.retain(|r| {
        area_filter.is_none_or(|a| r.area.eq_ignore_ascii_case(a))
            && kind_filter.is_none_or(|k| r.kind.eq_ignore_ascii_case(k))
    });
    rows.sort_by(|a, b| {
        b.updated_seq
            .cmp(&a.updated_seq)
            .then_with(|| a.proposal_id.cmp(&b.proposal_id))
    });

    let mut counts_by_status: BTreeMap<String, usize> = BTreeMap::new();
    let mut counts_by_area: BTreeMap<String, usize> = BTreeMap::new();
    for r in &rows {
        *counts_by_status.entry(r.status.clone()).or_insert(0) += 1;
        *counts_by_area.entry(r.area.clone()).or_insert(0) += 1;
    }

    let total = rows.len();
    let proposals: Vec<Value> = rows
        .into_iter()
        .take(limit)
        .map(|row| {
            let parsed_record: Value =
                serde_json::from_str(&row.payload_json).unwrap_or_else(|_| json!({}));
            let verification_passed = row.verification_passed
                || parsed_record
                    .get("verification")
                    .and_then(|v| v.get("passed"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let deep_link = parsed_record.get("deep_link").cloned().unwrap_or_else(|| {
                let area = match row.area.as_str() {
                    "engineering" => WorkspaceArea::Engineering,
                    "operations" => WorkspaceArea::Operations,
                    _ => WorkspaceArea::Books,
                };
                let link = DeepLink::new(
                    area,
                    row.company.as_str(),
                    format!("/proposals/{}", row.proposal_id),
                    BTreeMap::new(),
                );
                deep_link_json(&link)
            });
            json!({
                "proposal_id": row.proposal_id,
                "company": row.company.as_str(),
                "area": row.area,
                "kind": row.kind,
                "status": row.status,
                "proposed_by": row.proposed_by,
                "verification_passed": verification_passed,
                "updated_seq": row.updated_seq,
                "title": parsed_record.get("title").cloned().unwrap_or(Value::Null),
                "summary": parsed_record.get("summary").cloned().unwrap_or(Value::Null),
                "source": parsed_record.get("source").cloned().unwrap_or(Value::Null),
                "deep_link": deep_link,
                "record": parsed_record,
            })
        })
        .collect();

    Ok(ToolResult::Json(json!({
        "tenant_slug": resolved.tenant_slug,
        "source_mode": resolved.source_mode,
        "total": total,
        "returned": proposals.len(),
        "counts_by_status": counts_by_status,
        "counts_by_area": counts_by_area,
        "proposals": proposals,
    })))
}

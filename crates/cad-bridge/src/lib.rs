//! Deterministic Git CAD ↔ Tenant SQLite ERP/Books synchronization bridge.
//!
//! Dissolves the silo between Engineering's Git-tracked CAD project folders
//! (`bomcad.toml`, `parts.json`, `.step`, `.mesh`) and Books/Operations' ACID tenant SQLite
//! [`bomcad_master::MasterStore`] and [`bomcad_ledger::StockLedger`]:
//!
//! - [`sync_cad_project_to_master`]: reads a CAD project read-only, converts all `f64`
//!   quantities, prices, pack sizes, and labor minutes strictly to exact fixed-point
//!   [`rust_decimal::Decimal`], hashes every `.mesh`/`.step` CAD model via SHA-256, and
//!   idempotently upserts [`ItemRecord`] + [`BomRecord`] into [`MasterStore`] while preserving
//!   all private ERP/financial fields (revenue/COGS accounts, sell prices, other-plant MRP).
//!   **Zero private financial data is ever written into the Git CAD folder.**
//! - [`overlay_live_stock_on_materials`] / [`overlay_live_stock_on_materials_for_build`]:
//!   replaces stale `stock.json` balances with live [`StockLedger`] `Unrestricted` availability
//!   (strictly excluding [`StockBucket::ProjectQStock`], `Quarantine`, `Blocked`, and `InTransit`),
//!   so receiving stock in Books/Operations immediately clears Engineering's BOM shortages.

pub mod service;

pub use bomcad_io::discover_step_web_dir;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, PartId, PlantId, Revision, Unit,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomLineRecord, BomRecord, ItemKind, ItemRecord, ListQuery, MasterStore, PlantMrpSettings,
    StoredEntity,
};
use bomcad_platform_db::{ReadConnGuard, TenantDb};
use bomcad_project::{Kind as ProjectPartKind, Options as ProjectOptions, Part, Project, Stock, StockEntry};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Exact alias for `rusqlite::Connection` resolved through `bomcad_platform_db::ReadConnGuard`.
pub type SqliteConnection = <ReadConnGuard<'static> as std::ops::Deref>::Target;

// ============================================================================
// Strict Fixed-Point f64 -> Decimal Conversion
// ============================================================================

/// Converts a finite JSON/TOML `f64` strictly to an exact fixed-point [`Decimal`] using
/// shortest decimal formatting (avoiding binary IEEE-754 representation artifacts like
/// `4.2000000000000001776`). Rejects `NaN`, infinities, and out-of-range values.
pub fn f64_to_decimal(value: f64, label: &str) -> ErpResult<Decimal> {
    if !value.is_finite() {
        return Err(ErpError::Validation(format!(
            "{label} must be finite, got {value}"
        )));
    }
    if value == 0.0 {
        return Ok(Decimal::ZERO);
    }
    let formatted = format!("{value}");
    let parsed = if formatted.contains(['e', 'E']) {
        Decimal::from_scientific(&formatted)
    } else {
        Decimal::from_str(&formatted)
    };
    parsed
        .or_else(|_| Decimal::try_from(value))
        .map(|d| d.normalize())
        .map_err(|err| {
            ErpError::Validation(format!(
                "cannot convert {label} ({value}) to fixed-point Decimal: {err}"
            ))
        })
}

fn round_6dp(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
}

fn sha256_file(path: &Path) -> ErpResult<String> {
    let bytes = std::fs::read(path).map_err(|e| {
        ErpError::Storage(format!("cannot read CAD file '{}': {e}", path.display()))
    })?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

// ============================================================================
// 1. CAD Project -> MasterStore Synchronization
// ============================================================================

/// Outcome of upserting one CAD part or BOM into [`MasterStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncAction {
    Created,
    Updated,
    Unchanged,
}

/// Summary of one CAD part synchronized into [`MasterStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedItemSummary {
    pub part_id: PartId,
    pub name: String,
    pub kind: ItemKind,
    pub base_unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_unit_cost_6dp: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub labor_minutes: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_digest: Option<String>,
    pub bom_line_count: usize,
    pub item_action: SyncAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_action: Option<SyncAction>,
}

/// Complete deterministic report emitted by [`sync_cad_project_to_master`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadSyncReport {
    pub project_id: String,
    pub project_name: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub currency: Currency,
    pub items_created: usize,
    pub items_updated: usize,
    pub items_unchanged: usize,
    pub boms_created: usize,
    pub boms_updated: usize,
    pub boms_unchanged: usize,
    pub synced_items: Vec<SyncedItemSummary>,
    /// Map of project-relative CAD file path (`.mesh`, `.step`, `.stp`, etc.) -> SHA-256 hex digest.
    pub cad_digests: BTreeMap<String, String>,
    pub warnings: Vec<String>,
}

fn map_part_kind(part: &Part) -> ItemKind {
    match part.kind {
        ProjectPartKind::Assembly | ProjectPartKind::Made => ItemKind::Manufactured,
        ProjectPartKind::Bought => ItemKind::Purchased,
        ProjectPartKind::Tool => ItemKind::NonInventory,
        ProjectPartKind::File | ProjectPartKind::Other => {
            if !part.bom.is_empty() {
                ItemKind::Manufactured
            } else {
                ItemKind::Purchased
            }
        }
    }
}

fn explicit_part_revision(part: &Part) -> Option<Revision> {
    part.more
        .get("revision")
        .or_else(|| part.more.get("rev"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
}

fn part_revision(part: &Part) -> Revision {
    explicit_part_revision(part).unwrap_or_else(|| Revision::new("A"))
}

fn normalize_revision_token(rev: &str) -> String {
    let trimmed = rev.trim();
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("rev.")
        .or_else(|| lower.strip_prefix("rev "))
        .or_else(|| lower.strip_prefix("rev-"))
        .or_else(|| {
            if lower.starts_with("rev") && lower.len() > 3 {
                Some(&lower[3..])
            } else {
                None
            }
        })
        .unwrap_or(&lower);
    stripped.trim().to_ascii_uppercase()
}

/// Returns `true` when `incoming` represents a strictly newer engineering revision than `existing`
/// (e.g. `"Rev C"` > `"Rev B"`, `"B"` > `"A"`, `"AA"` > `"Z"`, `"10"` > `"2"`).
fn is_revision_newer(incoming: &Revision, existing: &Revision) -> bool {
    let inc = normalize_revision_token(incoming.as_str());
    let ex = normalize_revision_token(existing.as_str());
    if inc.is_empty() || inc == ex {
        return false;
    }
    if ex.is_empty() {
        return true;
    }
    if let (Ok(inc_num), Ok(ex_num)) = (inc.parse::<u64>(), ex.parse::<u64>()) {
        return inc_num > ex_num;
    }
    if inc.chars().all(|c| c.is_ascii_alphabetic()) && ex.chars().all(|c| c.is_ascii_alphabetic()) {
        return (inc.len(), inc.as_str()) > (ex.len(), ex.as_str());
    }
    inc > ex
}

/// Computes exact fixed-point unit cost (6dp) for every part bottom-up across the BOM DAG.
fn compute_rolled_up_costs(
    parts: &[&Part],
    labor_rate_per_hour: Option<Decimal>,
) -> ErpResult<BTreeMap<String, (Decimal, Option<Decimal>)>> {
    let by_id: BTreeMap<&str, &Part> = parts.iter().map(|p| (p.id.as_str(), *p)).collect();
    let mut cache: BTreeMap<String, (Decimal, Option<Decimal>)> = BTreeMap::new();
    let mut visiting: BTreeSet<String> = BTreeSet::new();

    fn resolve(
        id: &str,
        by_id: &BTreeMap<&str, &Part>,
        labor_rate: Option<Decimal>,
        cache: &mut BTreeMap<String, (Decimal, Option<Decimal>)>,
        visiting: &mut BTreeSet<String>,
    ) -> ErpResult<(Decimal, Option<Decimal>)> {
        if let Some(&val) = cache.get(id) {
            return Ok(val);
        }
        let Some(&part) = by_id.get(id) else {
            return Ok((Decimal::ZERO, None));
        };
        if !visiting.insert(id.to_string()) {
            return Err(ErpError::Validation(format!(
                "BOM cycle detected involving part '{id}'"
            )));
        }

        let labor_minutes = match part.labor_minutes {
            Some(m) => {
                let d = f64_to_decimal(m, &format!("part '{id}' labor_minutes"))?;
                if d < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "part '{id}' labor_minutes cannot be negative"
                    )));
                }
                Some(d)
            }
            None => None,
        };

        let labor_cost = match (labor_minutes, labor_rate) {
            (Some(mins), Some(rate)) => round_6dp((mins / Decimal::from(60)) * rate),
            _ => Decimal::ZERO,
        };

        // Direct purchase unit price from first priced buy entry: price / pack
        let buy_unit_cost = if let Some(buy) = part.buy.iter().find(|b| b.price.is_some()) {
            let price = f64_to_decimal(buy.price.unwrap(), &format!("part '{id}' buy.price"))?;
            let pack = f64_to_decimal(buy.pack, &format!("part '{id}' buy.pack"))?;
            if price < Decimal::ZERO || pack <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{id}' invalid buy price/pack ({price} / {pack})"
                )));
            }
            Some(round_6dp(price / pack))
        } else {
            None
        };

        let material_cost = if !part.bom.is_empty() && part.kind != ProjectPartKind::Bought {
            let mut sum = Decimal::ZERO;
            for line in &part.bom {
                let qty = f64_to_decimal(
                    line.quantity,
                    &format!("part '{id}' BOM qty for '{}'", line.part),
                )?;
                let (child_cost, _) = resolve(&line.part, by_id, labor_rate, cache, visiting)?;
                sum += qty * child_cost;
            }
            round_6dp(sum)
        } else {
            buy_unit_cost.unwrap_or(Decimal::ZERO)
        };

        let total_cost = round_6dp(material_cost + labor_cost);
        visiting.remove(id);
        cache.insert(id.to_string(), (total_cost, labor_minutes));
        Ok((total_cost, labor_minutes))
    }

    for part in parts {
        resolve(&part.id, &by_id, labor_rate_per_hour, &mut cache, &mut visiting)?;
    }
    Ok(cache)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleasedBomConflict {
    pub bom_id: String,
    pub part_id: String,
    pub revision: String,
    pub version: u64,
}

impl ReleasedBomConflict {
    fn from_bom(bom: &BomRecord, version: u64) -> Self {
        Self {
            bom_id: bom.id.clone(),
            part_id: bom.parent_item_id.as_str().to_string(),
            revision: bom.revision.as_str().to_string(),
            version,
        }
    }

    fn conflict_message(&self) -> String {
        format!(
            "Released BOM '{}' for part '{}' revision '{}' cannot be overwritten by CAD sync; open an ECO to revise this BOM",
            self.bom_id, self.part_id, self.revision
        )
    }

    fn to_erp_error(&self) -> ErpError {
        ErpError::ConcurrencyConflict {
            aggregate: self.conflict_message(),
            expected: self.version,
            actual: self.version,
        }
    }
}

enum SyncMasterError {
    ReleasedBom(ReleasedBomConflict),
    Erp(ErpError),
}

impl From<ErpError> for SyncMasterError {
    fn from(err: ErpError) -> Self {
        Self::Erp(err)
    }
}

fn is_draft_revision_label(rev: &str) -> bool {
    let trimmed = rev.trim();
    if trimmed.is_empty() {
        return true;
    }
    let u = trimmed.to_ascii_uppercase();
    matches!(u.as_str(), "0" | "00" | "DRAFT" | "WIP" | "PRELIM" | "PRELIMINARY")
        || ["DRAFT-", "DRAFT_", "WIP-", "WIP_"].into_iter().any(|p| u.starts_with(p))
        || ["-DRAFT", "_DRAFT", "-WIP", "_WIP"].into_iter().any(|s| u.ends_with(s))
}

fn revision_matches(a: &str, b: &str) -> bool {
    let ta = a.trim();
    let tb = b.trim();
    if ta.eq_ignore_ascii_case(tb) {
        return true;
    }
    let na = normalize_revision_token(ta);
    let nb = normalize_revision_token(tb);
    !na.is_empty() && na == nb
}

fn list_active_part_boms(conn: &SqliteConnection, company: &CompanyCode, part_id: &str) -> ErpResult<Vec<StoredEntity<BomRecord>>> {
    let q = ListQuery {
        company: Some(company.as_str().to_string()),
        parent_id: Some(part_id.to_string()),
        include_archived: false,
        limit: Some(1_000),
        ..Default::default()
    };
    Ok(MasterStore::list::<BomRecord>(conn, &q)?.items.into_iter().filter(|b| b.data.company == *company).collect())
}

fn has_implemented_eco_on_conn(conn: &SqliteConnection, company: &CompanyCode, part_id: &str, rev: &str, match_from: bool) -> ErpResult<bool> {
    Ok(MasterStore::list_ecos(conn, company.as_str())?.iter().any(|e| {
        e.part_id.as_str() == part_id
            && e.status.trim().eq_ignore_ascii_case("implemented")
            && (revision_matches(e.to_rev.as_str(), rev) || (match_from && revision_matches(e.from_rev.as_str(), rev)))
    }))
}

fn has_released_pdm_file_on_conn(conn: &SqliteConnection, company: &CompanyCode, part_id: &str, rev: &str) -> ErpResult<bool> {
    let has_table: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'tenant_files')",
        [],
        |row| row.get(0),
    )?;
    if has_table == 0 {
        return Ok(false);
    }
    let mut stmt = conn.prepare(
        "SELECT revision FROM tenant_files WHERE company = ?1 AND linked_entity_id = ?2 AND LOWER(TRIM(pdm_state)) = 'released'",
    )?;
    let rows = stmt.query_map([company.as_str(), part_id], |row| row.get::<_, Option<String>>(0))?;
    for row in rows {
        if let Some(file_rev) = row? && revision_matches(&file_rev, rev) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_item_revision_released_on_conn(conn: &SqliteConnection, company: &CompanyCode, part_id: &str, rev: &str) -> ErpResult<bool> {
    let rev = rev.trim();
    if is_draft_revision_label(rev) {
        return Ok(false);
    }
    let has_bom = list_active_part_boms(conn, company, part_id)?.iter().any(|b| revision_matches(b.data.revision.as_str(), rev));
    Ok(has_bom || has_implemented_eco_on_conn(conn, company, part_id, rev, true)? || has_released_pdm_file_on_conn(conn, company, part_id, rev)?)
}

fn find_matching_boms_on_conn(
    conn: &SqliteConnection,
    company: &CompanyCode,
    plant_id: &PlantId,
    part_id: &str,
    rev: &str,
    preferred_id: &str,
) -> ErpResult<Vec<StoredEntity<BomRecord>>> {
    let mut matched: Vec<_> = list_active_part_boms(conn, company, part_id)?
        .into_iter()
        .filter(|b| b.data.plant_id.as_str().trim() == plant_id.as_str().trim() && revision_matches(b.data.revision.as_str(), rev))
        .collect();
    matched.sort_by(|a, b| {
        (
            u8::from(a.data.id != preferred_id),
            u8::from(!a.data.alt_bom.trim().is_empty()),
            a.data.id.as_str(),
        )
            .cmp(&(
                u8::from(b.data.id != preferred_id),
                u8::from(!b.data.alt_bom.trim().is_empty()),
                b.data.id.as_str(),
            ))
    });
    Ok(matched)
}

fn is_bom_released_on_conn(
    conn: &SqliteConnection,
    bom: &BomRecord,
    pre_sync_item_revisions: &BTreeMap<String, Option<Revision>>,
) -> ErpResult<bool> {
    let rev = bom.revision.as_str().trim();
    if is_draft_revision_label(rev) {
        return Ok(false);
    }
    let part_id = bom.parent_item_id.as_str();
    let item_rev = match pre_sync_item_revisions.get(part_id) {
        Some(cached) => cached.as_ref().map(|r| r.as_str().to_string()),
        None => MasterStore::get::<ItemRecord>(conn, part_id)?
            .filter(|s| s.data.company == bom.company)
            .and_then(|s| s.data.revision)
            .map(|r| r.as_str().to_string()),
    };
    if item_rev.as_deref().is_some_and(|r| revision_matches(r, rev))
        || has_implemented_eco_on_conn(conn, &bom.company, part_id, rev, true)?
        || has_released_pdm_file_on_conn(conn, &bom.company, part_id, rev)?
    {
        return Ok(true);
    }
    let today = chrono::Utc::now().date_naive();
    Ok(bom.valid_to.is_some() || bom.valid_from.is_some_and(|d| d <= today))
}

/// Synchronizes a Git-tracked BOMCAD project (`bomcad.toml`, `parts.json`, `.step`, `.mesh`)
/// read-only into the tenant SQLite [`MasterStore`] (`ItemRecord` + `BomRecord`).
///
/// - Converts every `f64` quantity, price, pack size, and labor minute strictly to fixed-point
///   `Decimal` (no float artifacts).
/// - Computes deterministic SHA-256 digests of `.mesh`/`.step` CAD model files on disk.
/// - Preserves existing financial/ERP fields on already-synced items (`default_sell_price`,
///   GL accounts, `uom_conversions`, other-plant MRP settings).
/// - Rejects mutating a released BOM in place so released revisions change only via ECO.
/// - Leaves `project_root` untouched on disk.
pub fn sync_cad_project_to_master(
    project_root: &Path,
    company: &str,
    plant: &str,
    conn: &SqliteConnection,
) -> ErpResult<CadSyncReport> {
    match sync_cad_project_to_master_inner(project_root, company, plant, conn) {
        Ok(report) => Ok(report),
        Err(SyncMasterError::ReleasedBom(conflict)) => Err(conflict.to_erp_error()),
        Err(SyncMasterError::Erp(err)) => Err(err),
    }
}

fn sync_cad_project_to_master_inner(
    project_root: &Path,
    company: &str,
    plant: &str,
    conn: &SqliteConnection,
) -> Result<CadSyncReport, SyncMasterError> {
    let company = company.trim();
    let plant = plant.trim();
    if company.is_empty() {
        return Err(ErpError::Validation("company must not be empty".into()).into());
    }
    if plant.is_empty() {
        return Err(ErpError::Validation("plant must not be empty".into()).into());
    }

    let project = Project::open(project_root, &ProjectOptions::default())
        .map_err(|msg| ErpError::Validation(format!("failed to open CAD project: {msg}")))?;

    MasterStore::init_schema(conn)?;

    let mut warnings: Vec<String> = project
        .problems
        .iter()
        .map(|p| format!("{}: {}", p.file, p.message))
        .collect();

    let currency = match project
        .config
        .costs
        .as_ref()
        .and_then(|c| c.currency.as_deref())
    {
        Some(code) => Currency::new(code)?,
        None => Currency::USD,
    };
    let labor_rate = match project.config.costs.as_ref().and_then(|c| c.labor_rate) {
        Some(rate) => Some(f64_to_decimal(rate, "bomcad.toml costs.labor_rate")?),
        None => None,
    };

    // Select catalog parts (or all discovered parts when no parts.json exists)
    let target_parts: Vec<&Part> = if project.catalog_file.is_some() {
        project.parts.iter().filter(|p| !p.other).collect()
    } else {
        project.parts.iter().collect()
    };

    let costs = compute_rolled_up_costs(&target_parts, labor_rate)?;

    let mut cad_digests: BTreeMap<String, String> = BTreeMap::new();
    let mut resolve_model_digest = |rel_path: &str, warnings: &mut Vec<String>| -> Option<String> {
        if let Some(existing) = cad_digests.get(rel_path) {
            return Some(existing.clone());
        }
        let abs = project.root.join(rel_path);
        if !abs.is_file() {
            warnings.push(format!("CAD model file '{rel_path}' not found on disk"));
            return None;
        }
        match sha256_file(&abs) {
            Ok(hex) => {
                cad_digests.insert(rel_path.to_string(), hex.clone());
                Some(hex)
            }
            Err(err) => {
                warnings.push(format!("failed to hash CAD file '{rel_path}': {err}"));
                None
            }
        }
    };

    let company_code = CompanyCode::new(company);
    let plant_id = PlantId::new(plant);
    let mut items_created = 0usize;
    let mut items_updated = 0usize;
    let mut items_unchanged = 0usize;
    let mut boms_created = 0usize;
    let mut boms_updated = 0usize;
    let mut boms_unchanged = 0usize;
    let mut synced_items = Vec::with_capacity(target_parts.len());

    // First pass: upsert all ItemRecords
    let mut item_actions: BTreeMap<String, (SyncAction, Option<String>, Option<String>, ItemKind, Unit, Decimal, Option<Decimal>)> =
        BTreeMap::new();
    let mut pre_sync_item_revisions: BTreeMap<String, Option<Revision>> = BTreeMap::new();

    for part in &target_parts {
        let base_unit = Unit::parse(&part.unit).unwrap_or_else(|_| {
            warnings.push(format!(
                "part '{}' unit '{}' unknown in ERP UoM; defaulting to 'ea'",
                part.id, part.unit
            ));
            Unit::Ea
        });
        let kind = map_part_kind(part);
        let (std_cost, labor_minutes) = costs
            .get(&part.id)
            .copied()
            .unwrap_or((Decimal::ZERO, None));

        // Prefer primary model file (preferring .step/.stp/.mesh on disk; also hash companion read file if needed)
        let (cad_file, cad_digest) = if let Some(model) = part.models.first() {
            let primary_path = if project.root.join(&model.file).is_file() {
                &model.file
            } else {
                &model.read
            };
            let digest = resolve_model_digest(primary_path, &mut warnings);
            (Some(primary_path.clone()), digest)
        } else {
            (None, None)
        };

        // Also hash any additional .step/.mesh files attached to this part for complete traceability
        for extra_model in part.models.iter().skip(1) {
            let p = if project.root.join(&extra_model.file).is_file() {
                &extra_model.file
            } else {
                &extra_model.read
            };
            let _ = resolve_model_digest(p, &mut warnings);
        }

        let lead_time_days = part
            .buy
            .iter()
            .find_map(|b| b.lead_days)
            .and_then(|d| {
                if d.is_finite() && d >= 0.0 {
                    Some(d.round() as u32)
                } else {
                    None
                }
            });

        let existing = MasterStore::get::<ItemRecord>(conn, &part.id)?;
        pre_sync_item_revisions.insert(
            part.id.clone(),
            existing
                .as_ref()
                .filter(|e| e.data.company == company_code)
                .and_then(|e| e.data.revision.as_ref())
                .filter(|r| !r.as_str().trim().is_empty())
                .cloned(),
        );
        let mut plant_mrp = existing
            .as_ref()
            .map(|e| e.data.plant_mrp.clone())
            .unwrap_or_default();
        if let Some(lt) = lead_time_days {
            let entry = plant_mrp
                .entry(plant.to_string())
                .or_insert_with(PlantMrpSettings::default);
            if entry.lead_time_days == 0 {
                entry.lead_time_days = lt;
            }
        }

        let existing_rev = existing
            .as_ref()
            .and_then(|e| e.data.revision.as_ref())
            .filter(|r| !r.as_str().trim().is_empty())
            .cloned();
        let incoming_rev = explicit_part_revision(part);
        let resolved_revision = match (existing_rev, incoming_rev) {
            (Some(ex), Some(inc))
                if !is_draft_revision_label(inc.as_str()) && is_revision_newer(&inc, &ex) =>
            {
                if is_item_revision_released_on_conn(conn, &company_code, &part.id, ex.as_str())?
                    && !has_implemented_eco_on_conn(
                        conn,
                        &company_code,
                        &part.id,
                        inc.as_str(),
                        false,
                    )?
                {
                    warnings.push(format!(
                        "part '{}' is on released revision '{}'; preserving revision '{}' until an ECO implements '{}'",
                        part.id,
                        ex.as_str(),
                        ex.as_str(),
                        inc.as_str(),
                    ));
                    Some(ex)
                } else {
                    Some(inc)
                }
            }
            (Some(ex), _) => Some(ex),
            (None, inc) => inc,
        };

        let candidate = ItemRecord {
            id: PartId::new(part.id.clone()),
            company: company_code.clone(),
            sku: part.id.clone(),
            name: part.name.clone(),
            description: part.description.clone().unwrap_or_default(),
            kind,
            base_unit,
            uom_conversions: existing
                .as_ref()
                .map(|e| e.data.uom_conversions.clone())
                .unwrap_or_default(),
            standard_unit_cost_6dp: std_cost,
            default_sell_price: existing
                .as_ref()
                .map(|e| e.data.default_sell_price)
                .unwrap_or(Decimal::ZERO),
            revenue_account: existing
                .as_ref()
                .and_then(|e| e.data.revenue_account.clone()),
            cogs_account: existing.as_ref().and_then(|e| e.data.cogs_account.clone()),
            inventory_account: existing
                .as_ref()
                .and_then(|e| e.data.inventory_account.clone()),
            service_tax_category: existing
                .as_ref()
                .and_then(|e| e.data.service_tax_category.clone()),
            cad_part_id: Some(part.id.clone()),
            cad_file: cad_file.clone(),
            cad_digest: cad_digest.clone(),
            min_remaining_shelf_life_days: existing
                .as_ref()
                .and_then(|e| e.data.min_remaining_shelf_life_days),
            total_shelf_life_days: existing
                .as_ref()
                .and_then(|e| e.data.total_shelf_life_days),
            valuation_method: existing
                .as_ref()
                .and_then(|e| e.data.valuation_method.clone()),
            plant_mrp,
            revision: resolved_revision,
            material_status: existing
                .as_ref()
                .and_then(|e| e.data.material_status.clone()),
            purchasing_group: existing
                .as_ref()
                .and_then(|e| e.data.purchasing_group.clone()),
            procurement_type: existing
                .as_ref()
                .and_then(|e| e.data.procurement_type.clone()),
        };

        let action = match existing {
            None => {
                MasterStore::create(conn, &candidate)?;
                items_created += 1;
                SyncAction::Created
            }
            Some(stored) => {
                if stored.data == candidate {
                    items_unchanged += 1;
                    SyncAction::Unchanged
                } else {
                    MasterStore::update(conn, &candidate, stored.version)?;
                    items_updated += 1;
                    SyncAction::Updated
                }
            }
        };

        item_actions.insert(
            part.id.clone(),
            (action, cad_file, cad_digest, kind, base_unit, std_cost, labor_minutes),
        );
    }

    // Second pass: upsert BomRecords for every part with non-empty BOM
    for part in &target_parts {
        let (item_action, cad_file, cad_digest, kind, base_unit, std_cost, labor_minutes) =
            item_actions.remove(&part.id).unwrap();

        let (bom_id, bom_action) = if !part.bom.is_empty() {
            let rev = part_revision(part);
            let default_id = format!("BOM-{}-{}-{}", plant, part.id, rev.as_str());
            let mut lines = Vec::with_capacity(part.bom.len());
            for line in &part.bom {
                let qty_per = f64_to_decimal(
                    line.quantity,
                    &format!("part '{}' BOM line '{}' quantity", part.id, line.part),
                )?;
                let unit = Unit::parse(&line.unit).unwrap_or_else(|_| {
                    warnings.push(format!(
                        "BOM line '{}' -> '{}' unit '{}' unknown; defaulting to 'ea'",
                        part.id, line.part, line.unit
                    ));
                    Unit::Ea
                });
                lines.push(BomLineRecord {
                    component_item_id: PartId::new(line.part.clone()),
                    qty_per,
                    unit,
                    fixed_qty: false,
                    component_scrap_pct: Decimal::ZERO,
                    is_phantom: false,
                    operation_seq: None,
                    is_optional: false,
                    effective_from: None,
                    effective_to: None,
                    alt_group: None,
                    usage_probability_pct: None,
                    is_co_product: false,
                    is_by_product: false,
                });
            }

            let matched_boms = find_matching_boms_on_conn(conn, &company_code, &plant_id, &part.id, rev.as_str(), &default_id)?;
            let mut released_conflict: Option<ReleasedBomConflict> = None;
            let mut unchanged_id: Option<String> = None;
            for existing in &matched_boms {
                if is_bom_released_on_conn(conn, &existing.data, &pre_sync_item_revisions)? {
                    if existing.data.lines == lines && existing.data.base_qty == Decimal::ONE {
                        unchanged_id = Some(existing.data.id.clone());
                        break;
                    }
                    released_conflict.get_or_insert_with(|| ReleasedBomConflict::from_bom(&existing.data, existing.version));
                }
            }
            if let Some(id) = unchanged_id {
                boms_unchanged += 1;
                (Some(id), Some(SyncAction::Unchanged))
            } else if let Some(conflict) = released_conflict {
                return Err(SyncMasterError::ReleasedBom(conflict));
            } else {
                let existing = matched_boms.into_iter().next();
                let bom_id = existing.as_ref().map(|b| b.data.id.clone()).unwrap_or(default_id);
                let candidate_bom = BomRecord {
                    id: bom_id.clone(),
                    company: company_code.clone(),
                    plant_id: plant_id.clone(),
                    parent_item_id: PartId::new(part.id.clone()),
                    revision: existing.as_ref().map(|b| b.data.revision.clone()).unwrap_or(rev),
                    alt_bom: existing.as_ref().map(|b| b.data.alt_bom.clone()).unwrap_or_default(),
                    valid_from: existing.as_ref().and_then(|b| b.data.valid_from),
                    valid_to: existing.as_ref().and_then(|b| b.data.valid_to),
                    base_qty: Decimal::ONE,
                    lines,
                };
                let act = match existing {
                    Some(stored) if stored.data == candidate_bom => {
                        boms_unchanged += 1;
                        SyncAction::Unchanged
                    }
                    Some(stored) => {
                        MasterStore::update(conn, &candidate_bom, stored.version)?;
                        boms_updated += 1;
                        SyncAction::Updated
                    }
                    None => {
                        if is_bom_released_on_conn(conn, &candidate_bom, &pre_sync_item_revisions)? {
                            return Err(SyncMasterError::ReleasedBom(ReleasedBomConflict::from_bom(&candidate_bom, 0)));
                        }
                        MasterStore::create(conn, &candidate_bom)?;
                        boms_created += 1;
                        SyncAction::Created
                    }
                };
                (Some(bom_id), Some(act))
            }
        } else {
            (None, None)
        };

        synced_items.push(SyncedItemSummary {
            part_id: PartId::new(part.id.clone()),
            name: part.name.clone(),
            kind,
            base_unit,
            standard_unit_cost_6dp: std_cost,
            labor_minutes,
            cad_file,
            cad_digest,
            bom_line_count: part.bom.len(),
            item_action,
            bom_id,
            bom_action,
        });
    }

    Ok(CadSyncReport {
        project_id: project.id,
        project_name: project.name,
        company: company_code,
        plant: plant_id,
        currency,
        items_created,
        items_updated,
        items_unchanged,
        boms_created,
        boms_updated,
        boms_unchanged,
        synced_items,
        cad_digests,
        warnings,
    })
}

/// Convenience wrapper around [`sync_cad_project_to_master`] executing inside an atomic
/// `BEGIN IMMEDIATE` transaction on a [`TenantDb`].
pub fn sync_cad_project_to_tenant_db(
    project_root: &Path,
    company: &str,
    plant: &str,
    db: &TenantDb,
) -> ErpResult<CadSyncReport> {
    db.with_writer_tx(|tx| sync_cad_project_to_master(project_root, company, plant, tx))
}

pub(crate) fn sync_cad_project_to_tenant_db_checked(
    project_root: &Path,
    company: &str,
    plant: &str,
    db: &TenantDb,
) -> service::CadServiceResult<CadSyncReport> {
    let mut released_conflict: Option<ReleasedBomConflict> = None;
    let res = db.with_writer_tx(|tx| {
        match sync_cad_project_to_master_inner(project_root, company, plant, tx) {
            Ok(report) => Ok(report),
            Err(SyncMasterError::ReleasedBom(conflict)) => {
                let err = conflict.to_erp_error();
                released_conflict = Some(conflict);
                Err(err)
            }
            Err(SyncMasterError::Erp(err)) => Err(err),
        }
    });
    if let Some(conflict) = released_conflict {
        return Err(service::CadServiceError::Conflict(
            conflict.conflict_message(),
        ));
    }
    Ok(res?)
}

// ============================================================================
// 2. Live StockLedger Overlay onto Engineering Materials / Shortages
// ============================================================================

/// Identifies where the overlaid available balance originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveStockSource {
    /// Sourced from live [`StockBucket::Unrestricted`] positions in [`StockLedger`].
    LiveStockLedger,
    /// Part has zero unrestricted balance in [`StockLedger`] (never falls back to stale `stock.json`).
    LiveLedgerZero,
}

/// One part's live Books/Operations stock overlaid against Engineering's BOM requirement and stale `stock.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveMaterialRow {
    pub part_id: PartId,
    pub name: String,
    pub unit: Unit,
    pub kind: ItemKind,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub stale_on_hand: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub stale_reserved: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub stale_available: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub stale_on_order: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub live_unrestricted_on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub live_unrestricted_reserved: Decimal,
    /// Live available balance strictly from `StockBucket::Unrestricted` (`on_hand - reserved`, >= 0).
    /// Strictly excludes `ProjectQStock`, `Quarantine`, `Blocked`, and `InTransit`.
    #[serde(with = "rust_decimal::serde::str")]
    pub live_available: Decimal,
    /// Quantity held in `StockBucket::ProjectQStock(_)` (tracked for visibility, STRICTLY excluded from `live_available`).
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_q_stock: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quarantine_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub blocked_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub in_transit_qty: Decimal,
    /// `live_available - stale_available.unwrap_or(0)`.
    #[serde(with = "rust_decimal::serde::str")]
    pub availability_delta: Decimal,
    /// BOM requirement for `build_qty` (netted top-down using live stock).
    #[serde(with = "rust_decimal::serde::str")]
    pub needed: Decimal,
    /// Shortage computed against stale `stock.json` for `build_qty`.
    #[serde(with = "rust_decimal::serde::str")]
    pub stale_shortage: Decimal,
    /// Shortage computed against live `StockLedger` Unrestricted stock for `build_qty`.
    #[serde(with = "rust_decimal::serde::str")]
    pub live_shortage: Decimal,
    /// Shortage immediately eliminated by live Books/Operations receipts (`(stale_shortage - live_shortage).max(0)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub shortage_cleared: Decimal,
    pub stock_source: LiveStockSource,
}

/// Top-down BOM netting snapshot for a specific build quantity comparing stale vs live shortages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildShortageComparison {
    pub root_part_id: Option<PartId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub build_qty: Decimal,
    pub rows: Vec<LiveMaterialRow>,
    pub total_stale_shortage_lines: usize,
    pub total_live_shortage_lines: usize,
}

impl BuildShortageComparison {
    pub fn part(&self, part_id: &str) -> Option<&LiveMaterialRow> {
        self.rows.iter().find(|r| r.part_id.as_str() == part_id)
    }
}

/// Complete live-inventory overlay over an Engineering CAD project's BOM & materials plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveMaterialsOverlay {
    pub project_id: String,
    pub project_name: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_part_id: Option<PartId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub build_qty: Decimal,
    pub rows: Vec<LiveMaterialRow>,
    pub buildable_units_stale: u64,
    pub buildable_units_live: u64,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_excluded_q_stock: Decimal,
    pub stale_shortage_count: usize,
    pub live_shortage_count: usize,
    /// Internal BOM edges retained so `net_for_build(qty)` can re-evaluate any build quantity
    /// without re-reading disk.
    #[serde(skip)]
    bom_graph: BTreeMap<String, Vec<(String, Decimal)>>,
    #[serde(skip)]
    topological_order: Vec<String>,
    #[serde(skip)]
    passes_down_set: BTreeSet<String>,
}

impl LiveMaterialsOverlay {
    /// Looks up one overlaid part row by part ID.
    pub fn part(&self, part_id: &str) -> Option<&LiveMaterialRow> {
        self.rows.iter().find(|r| r.part_id.as_str() == part_id)
    }

    /// Re-evaluates top-down BOM netting and stale vs live shortages for any `build_qty`
    /// (e.g. `Decimal::from(10)` builds of `PM-0001`).
    pub fn net_for_build(&self, build_qty: Decimal) -> ErpResult<BuildShortageComparison> {
        if build_qty < Decimal::ZERO {
            return Err(ErpError::Validation("build_qty cannot be negative".into()));
        }
        let stale_avail: BTreeMap<&str, Decimal> = self
            .rows
            .iter()
            .map(|r| (r.part_id.as_str(), r.stale_available.unwrap_or(Decimal::ZERO)))
            .collect();
        let live_avail: BTreeMap<&str, Decimal> = self
            .rows
            .iter()
            .map(|r| (r.part_id.as_str(), r.live_available))
            .collect();

        let stale_net = net_bom(
            &self.topological_order,
            &self.bom_graph,
            &self.passes_down_set,
            &stale_avail,
            build_qty,
        );
        let live_net = net_bom(
            &self.topological_order,
            &self.bom_graph,
            &self.passes_down_set,
            &live_avail,
            build_qty,
        );

        let root_str = self.root_part_id.as_ref().map(PartId::as_str);
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut total_stale_shortage_lines = 0usize;
        let mut total_live_shortage_lines = 0usize;

        for base in &self.rows {
            let mut row = base.clone();
            if Some(row.part_id.as_str()) == root_str {
                row.needed = build_qty;
                row.stale_shortage = Decimal::ZERO;
                row.live_shortage = Decimal::ZERO;
                row.shortage_cleared = Decimal::ZERO;
            } else {
                let (live_need, live_short) = live_net
                    .get(row.part_id.as_str())
                    .copied()
                    .unwrap_or((Decimal::ZERO, Decimal::ZERO));
                let (_, stale_short) = stale_net
                    .get(row.part_id.as_str())
                    .copied()
                    .unwrap_or((Decimal::ZERO, Decimal::ZERO));
                row.needed = live_need.normalize();
                row.stale_shortage = stale_short.normalize();
                row.live_shortage = live_short.normalize();
                row.shortage_cleared = (stale_short - live_short).max(Decimal::ZERO).normalize();
                if row.stale_shortage > Decimal::ZERO {
                    total_stale_shortage_lines += 1;
                }
                if row.live_shortage > Decimal::ZERO {
                    total_live_shortage_lines += 1;
                }
            }
            rows.push(row);
        }

        Ok(BuildShortageComparison {
            root_part_id: self.root_part_id.clone(),
            build_qty,
            rows,
            total_stale_shortage_lines,
            total_live_shortage_lines,
        })
    }

    /// Synthesizes an in-memory [`bomcad_project::Stock`] snapshot reflecting live `StockLedger`
    /// `Unrestricted` balances (never written back to disk).
    pub fn to_live_project_stock(&self) -> Stock {
        let entries = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| StockEntry {
                part: r.part_id.as_str().to_string(),
                on_hand: Some(r.live_unrestricted_on_hand.to_f64().unwrap_or(0.0)),
                on_order: r.in_transit_qty.to_f64().unwrap_or(0.0),
                reserved: r.live_unrestricted_reserved.to_f64().unwrap_or(0.0),
                counted: None,
                estimated: false,
                location: None,
                note: if r.excluded_q_stock > Decimal::ZERO {
                    Some(format!(
                        "Live StockLedger (excluded {} ProjectQStock)",
                        r.excluded_q_stock.normalize()
                    ))
                } else {
                    Some("Live StockLedger".to_string())
                },
                line: (i + 1) as u32,
            })
            .collect();
        Stock {
            file: "live:stock_ledger".to_string(),
            entries,
        }
    }
}

fn select_root_part(project: &Project, explicit_root: Option<&str>) -> Option<String> {
    if let Some(root) = explicit_root {
        return project
            .parts
            .iter()
            .find(|p| p.id == root)
            .map(|p| p.id.clone());
    }
    if let Some(cr) = &project.cost_root
        && project.parts.iter().any(|p| &p.id == cr && !p.bom.is_empty())
    {
        return Some(cr.clone());
    }
    for root in &project.roots {
        if project
            .parts
            .iter()
            .any(|p| &p.id == root && !p.bom.is_empty())
        {
            return Some(root.clone());
        }
    }
    project
        .parts
        .iter()
        .find(|p| !p.bom.is_empty())
        .map(|p| p.id.clone())
}

fn build_topological_order(
    root: &str,
    bom_graph: &BTreeMap<String, Vec<(String, Decimal)>>,
    passes_down: &BTreeSet<String>,
) -> Vec<String> {
    // Post-order DFS reversed gives parents-before-children ordering for DAG netting.
    let mut visited = BTreeSet::new();
    let mut post = Vec::new();
    fn dfs(
        node: &str,
        bom_graph: &BTreeMap<String, Vec<(String, Decimal)>>,
        passes_down: &BTreeSet<String>,
        visited: &mut BTreeSet<String>,
        post: &mut Vec<String>,
    ) {
        if !visited.insert(node.to_string()) {
            return;
        }
        if passes_down.contains(node)
            && let Some(children) = bom_graph.get(node)
        {
            for (child, _) in children {
                dfs(child, bom_graph, passes_down, visited, post);
            }
        }
        post.push(node.to_string());
    }
    dfs(root, bom_graph, passes_down, &mut visited, &mut post);
    post.reverse();
    post
}

fn net_bom(
    order: &[String],
    bom_graph: &BTreeMap<String, Vec<(String, Decimal)>>,
    passes_down: &BTreeSet<String>,
    available: &BTreeMap<&str, Decimal>,
    build_qty: Decimal,
) -> BTreeMap<String, (Decimal, Decimal)> {
    let mut needs: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut out: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for (idx, part_id) in order.iter().enumerate() {
        let need = if idx == 0 {
            build_qty
        } else {
            needs.get(part_id).copied().unwrap_or(Decimal::ZERO)
        };
        let short = if idx == 0 {
            need
        } else {
            let avail = available.get(part_id.as_str()).copied().unwrap_or(Decimal::ZERO);
            (need - avail).max(Decimal::ZERO)
        };
        if passes_down.contains(part_id)
            && let Some(lines) = bom_graph.get(part_id)
        {
            for (child, qty_per) in lines {
                *needs.entry(child.clone()).or_insert(Decimal::ZERO) += short * *qty_per;
            }
        }
        out.insert(part_id.clone(), (need, short));
    }
    out
}

fn compute_max_buildable(
    order: &[String],
    bom_graph: &BTreeMap<String, Vec<(String, Decimal)>>,
    passes_down: &BTreeSet<String>,
    available: &BTreeMap<&str, Decimal>,
) -> u64 {
    if order.len() <= 1 {
        return 0;
    }
    let leaves: Vec<&String> = order
        .iter()
        .skip(1)
        .filter(|id| !passes_down.contains(*id))
        .collect();
    if leaves.is_empty() {
        return 0;
    }
    let feasible = |count: u64| {
        let netted = net_bom(order, bom_graph, passes_down, available, Decimal::from(count));
        leaves
            .iter()
            .all(|id| netted.get(*id).map_or(Decimal::ZERO, |v| v.1) <= Decimal::ZERO)
    };
    const MAX_BUILDS: u64 = 1_000_000;
    if feasible(MAX_BUILDS) {
        return MAX_BUILDS;
    }
    let (mut lo, mut hi) = (0u64, MAX_BUILDS);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if feasible(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Replaces stale `stock.json` quantities with live [`StockLedger`] `Unrestricted` balances
/// (strictly excluding [`StockBucket::ProjectQStock`], `Quarantine`, `Blocked`, and `InTransit`)
/// for a default build of 1 unit of the project's root assembly.
///
/// Use [`LiveMaterialsOverlay::net_for_build`] or [`overlay_live_stock_on_materials_for_build`]
/// to evaluate shortages at any build quantity (e.g. `10×` builds).
pub fn overlay_live_stock_on_materials(
    project_root: &Path,
    company: &str,
    stock_ledger: &StockLedger,
) -> ErpResult<LiveMaterialsOverlay> {
    overlay_live_stock_on_materials_for_build(
        project_root,
        company,
        stock_ledger,
        None,
        Decimal::ONE,
    )
}

/// Replaces stale `stock.json` quantities with live [`StockLedger`] `Unrestricted` balances
/// (strictly excluding [`StockBucket::ProjectQStock`]) for an explicit `root_part` and `build_qty`.
pub fn overlay_live_stock_on_materials_for_build(
    project_root: &Path,
    company: &str,
    stock_ledger: &StockLedger,
    root_part: Option<&str>,
    build_qty: Decimal,
) -> ErpResult<LiveMaterialsOverlay> {
    let company = company.trim();
    if company.is_empty() {
        return Err(ErpError::Validation("company must not be empty".into()));
    }
    if stock_ledger.company.as_str() != company {
        return Err(ErpError::Validation(format!(
            "stock_ledger company '{}' does not match requested company '{}'",
            stock_ledger.company, company
        )));
    }
    if build_qty < Decimal::ZERO {
        return Err(ErpError::Validation("build_qty cannot be negative".into()));
    }

    let project = Project::open(project_root, &ProjectOptions::default())
        .map_err(|msg| ErpError::Validation(format!("failed to open CAD project: {msg}")))?;

    let target_parts: Vec<&Part> = if project.catalog_file.is_some() {
        project.parts.iter().filter(|p| !p.other).collect()
    } else {
        project.parts.iter().collect()
    };

    // Build exact Decimal BOM graph
    let mut bom_graph: BTreeMap<String, Vec<(String, Decimal)>> = BTreeMap::new();
    let mut passes_down_set: BTreeSet<String> = BTreeSet::new();
    for part in &target_parts {
        if !part.bom.is_empty() && part.kind != ProjectPartKind::Bought {
            passes_down_set.insert(part.id.clone());
        }
        if !part.bom.is_empty() {
            let mut edges = Vec::with_capacity(part.bom.len());
            for line in &part.bom {
                let qty = f64_to_decimal(
                    line.quantity,
                    &format!("part '{}' BOM line '{}' quantity", part.id, line.part),
                )?;
                edges.push((line.part.clone(), qty));
            }
            bom_graph.insert(part.id.clone(), edges);
        }
    }

    let chosen_root = select_root_part(&project, root_part);
    let topological_order = chosen_root
        .as_deref()
        .map(|r| build_topological_order(r, &bom_graph, &passes_down_set))
        .unwrap_or_default();

    // Aggregate live StockLedger positions by part_id strictly separating Unrestricted vs ProjectQStock
    #[derive(Default)]
    struct BucketAccum {
        unrestricted_on_hand: Decimal,
        unrestricted_reserved: Decimal,
        unrestricted_available: Decimal,
        q_stock: Decimal,
        quarantine: Decimal,
        blocked: Decimal,
        in_transit: Decimal,
        has_unrestricted_position: bool,
    }
    let mut live_by_part: BTreeMap<String, BucketAccum> = BTreeMap::new();
    for pos in stock_ledger.positions() {
        if pos.key.company.as_str() != company {
            continue;
        }
        let acc = live_by_part
            .entry(pos.key.part_id.as_str().to_string())
            .or_default();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                acc.has_unrestricted_position = true;
                acc.unrestricted_on_hand += pos.on_hand;
                acc.unrestricted_reserved += pos.reserved;
                acc.unrestricted_available += (pos.on_hand - pos.reserved).max(Decimal::ZERO);
            }
            StockBucket::ProjectQStock(_) => {
                // STRICTLY EXCLUDED from general Engineering availability!
                acc.q_stock += pos.on_hand;
            }
            StockBucket::Quarantine => acc.quarantine += pos.on_hand,
            StockBucket::Blocked => acc.blocked += pos.on_hand,
            StockBucket::InTransit => acc.in_transit += pos.on_hand,
            StockBucket::AtSubcontractor { .. } => {
                // Out at outside vendor (anodize/heat-treat/subcontract): excluded from on-hand available
                acc.in_transit += pos.on_hand;
            }
            StockBucket::SalesOrderEStock { .. }
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {
                // Dedicated MTO sales-order E-stock, vendor consignment K-stock, and customer
                // returns are STRICTLY EXCLUDED from general Engineering `live_available`!
            }
        }
    }

    // Build stale & live availability maps for BOM netting
    let mut stale_avail_map: BTreeMap<&str, Decimal> = BTreeMap::new();
    let mut live_avail_map: BTreeMap<&str, Decimal> = BTreeMap::new();

    struct RawRow<'a> {
        part: &'a Part,
        stale_on_hand: Option<Decimal>,
        stale_reserved: Decimal,
        stale_available: Option<Decimal>,
        stale_on_order: Decimal,
        live_on_hand: Decimal,
        live_reserved: Decimal,
        live_available: Decimal,
        q_stock: Decimal,
        quarantine: Decimal,
        blocked: Decimal,
        in_transit: Decimal,
        stock_source: LiveStockSource,
    }

    let mut raw_rows = Vec::with_capacity(target_parts.len());
    let mut total_excluded_q_stock = Decimal::ZERO;

    for part in &target_parts {
        let stale_entry = project.stock.as_ref().and_then(|s| s.entry(&part.id));
        let stale_on_hand = match stale_entry.and_then(|e| e.on_hand) {
            Some(v) => Some(f64_to_decimal(v, &format!("stock.json {} on_hand", part.id))?),
            None => None,
        };
        let stale_reserved = match stale_entry {
            Some(e) => f64_to_decimal(e.reserved, &format!("stock.json {} reserved", part.id))?,
            None => Decimal::ZERO,
        };
        let stale_on_order = match stale_entry {
            Some(e) => f64_to_decimal(e.on_order, &format!("stock.json {} on_order", part.id))?,
            None => Decimal::ZERO,
        };
        let stale_available =
            stale_on_hand.map(|oh| (oh - stale_reserved).max(Decimal::ZERO).normalize());

        let acc = live_by_part.get(&part.id);
        let live_on_hand = acc.map_or(Decimal::ZERO, |a| a.unrestricted_on_hand);
        let live_reserved = acc.map_or(Decimal::ZERO, |a| a.unrestricted_reserved);
        let live_available = acc.map_or(Decimal::ZERO, |a| a.unrestricted_available);
        let q_stock = acc.map_or(Decimal::ZERO, |a| a.q_stock);
        let quarantine = acc.map_or(Decimal::ZERO, |a| a.quarantine);
        let blocked = acc.map_or(Decimal::ZERO, |a| a.blocked);
        let in_transit = acc.map_or(Decimal::ZERO, |a| a.in_transit);
        let stock_source = if acc.is_some_and(|a| a.has_unrestricted_position) {
            LiveStockSource::LiveStockLedger
        } else {
            LiveStockSource::LiveLedgerZero
        };

        total_excluded_q_stock += q_stock;
        stale_avail_map.insert(part.id.as_str(), stale_available.unwrap_or(Decimal::ZERO));
        live_avail_map.insert(part.id.as_str(), live_available);

        raw_rows.push(RawRow {
            part,
            stale_on_hand,
            stale_reserved,
            stale_available,
            stale_on_order,
            live_on_hand,
            live_reserved,
            live_available,
            q_stock,
            quarantine,
            blocked,
            in_transit,
            stock_source,
        });
    }

    let stale_net = net_bom(
        &topological_order,
        &bom_graph,
        &passes_down_set,
        &stale_avail_map,
        build_qty,
    );
    let live_net = net_bom(
        &topological_order,
        &bom_graph,
        &passes_down_set,
        &live_avail_map,
        build_qty,
    );

    let buildable_units_stale = compute_max_buildable(
        &topological_order,
        &bom_graph,
        &passes_down_set,
        &stale_avail_map,
    );
    let buildable_units_live = compute_max_buildable(
        &topological_order,
        &bom_graph,
        &passes_down_set,
        &live_avail_map,
    );

    let mut rows = Vec::with_capacity(raw_rows.len());
    let mut stale_shortage_count = 0usize;
    let mut live_shortage_count = 0usize;

    for rr in raw_rows {
        let is_root = chosen_root.as_deref() == Some(rr.part.id.as_str());
        let (needed, stale_shortage, live_shortage) = if is_root {
            (build_qty, Decimal::ZERO, Decimal::ZERO)
        } else {
            let (l_need, l_short) = live_net
                .get(&rr.part.id)
                .copied()
                .unwrap_or((Decimal::ZERO, Decimal::ZERO));
            let (_, s_short) = stale_net
                .get(&rr.part.id)
                .copied()
                .unwrap_or((Decimal::ZERO, Decimal::ZERO));
            (l_need, s_short, l_short)
        };
        if stale_shortage > Decimal::ZERO {
            stale_shortage_count += 1;
        }
        if live_shortage > Decimal::ZERO {
            live_shortage_count += 1;
        }
        let unit = Unit::parse(&rr.part.unit).unwrap_or(Unit::Ea);
        let availability_delta =
            (rr.live_available - rr.stale_available.unwrap_or(Decimal::ZERO)).normalize();

        rows.push(LiveMaterialRow {
            part_id: PartId::new(rr.part.id.clone()),
            name: rr.part.name.clone(),
            unit,
            kind: map_part_kind(rr.part),
            stale_on_hand: rr.stale_on_hand,
            stale_reserved: rr.stale_reserved.normalize(),
            stale_available: rr.stale_available,
            stale_on_order: rr.stale_on_order.normalize(),
            live_unrestricted_on_hand: rr.live_on_hand.normalize(),
            live_unrestricted_reserved: rr.live_reserved.normalize(),
            live_available: rr.live_available.normalize(),
            excluded_q_stock: rr.q_stock.normalize(),
            quarantine_qty: rr.quarantine.normalize(),
            blocked_qty: rr.blocked.normalize(),
            in_transit_qty: rr.in_transit.normalize(),
            availability_delta,
            needed: needed.normalize(),
            stale_shortage: stale_shortage.normalize(),
            live_shortage: live_shortage.normalize(),
            shortage_cleared: (stale_shortage - live_shortage).max(Decimal::ZERO).normalize(),
            stock_source: rr.stock_source,
        });
    }

    Ok(LiveMaterialsOverlay {
        project_id: project.id,
        project_name: project.name,
        company: CompanyCode::new(company),
        root_part_id: chosen_root.map(PartId::new),
        build_qty: build_qty.normalize(),
        rows,
        buildable_units_stale,
        buildable_units_live,
        total_excluded_q_stock: total_excluded_q_stock.normalize(),
        stale_shortage_count,
        live_shortage_count,
        bom_graph,
        topological_order,
        passes_down_set,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{
        AccountCode, Actor, InMemoryEventStore, Qty, WbsId,
    };
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
    use chrono::NaiveDate;
    use std::path::PathBuf;

    fn pump_mount_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount")
    }

    fn snapshot_dir_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else if p.is_file() {
                    let rel = p.strip_prefix(base).unwrap().to_path_buf();
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    fn copy_dir_all(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap().flatten() {
            let p = entry.path();
            let target = dst.join(entry.file_name());
            if p.is_dir() {
                copy_dir_all(&p, &target);
            } else if p.is_file() {
                std::fs::copy(&p, &target).unwrap();
            }
        }
    }

    #[test]
    fn sync_pump_mount_to_master_converts_exact_decimals_hashes_cad_and_never_touches_git_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let project_copy = tmp.path().join("pump-mount");
        copy_dir_all(&pump_mount_dir(), &project_copy);
        let before_tree = snapshot_dir_tree(&project_copy);

        let db = TenantDb::open_in_memory().unwrap();
        let report = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();

        // 1. Zero files created/modified in the Git CAD folder!
        let after_tree = snapshot_dir_tree(&project_copy);
        assert_eq!(before_tree, after_tree, "CAD Git folder must remain 100% read-only");

        // 2. All 8 catalog parts synced cleanly, 2 BOMs created (PM-0001 and PM-0003)
        assert_eq!(report.items_created, 8);
        assert_eq!(report.items_updated, 0);
        assert_eq!(report.boms_created, 2);
        assert_eq!(report.currency, Currency::USD);
        assert!(
            report.cad_digests.contains_key("cad/pump-mount.mesh"),
            "cad_digests = {:?}",
            report.cad_digests
        );
        assert_eq!(report.cad_digests["cad/pump-mount.mesh"].len(), 64);

        // 3. Verify strict exact Decimal conversion (zero float artifacts!)
        db.with_reader(|conn| {
            // PM-0005 Screw: $4.20 / 50 pack = exact 0.084000
            let screw = MasterStore::get::<ItemRecord>(conn, "PM-0005")?.unwrap().data;
            assert_eq!(screw.standard_unit_cost_6dp, Decimal::new(84, 3));
            assert_eq!(screw.kind, ItemKind::Purchased);

            // PM-0008 PETG: $22.00 / 1000 g = exact 0.022000 per g
            let petg = MasterStore::get::<ItemRecord>(conn, "PM-0008")?.unwrap().data;
            assert_eq!(petg.base_unit, Unit::G);
            assert_eq!(petg.standard_unit_cost_6dp, Decimal::new(22, 3));

            // PM-0004 Pump: $24.000000, linked to cad/pump-mount.mesh with 64-char SHA-256
            let pump = MasterStore::get::<ItemRecord>(conn, "PM-0004")?.unwrap().data;
            assert_eq!(pump.standard_unit_cost_6dp, Decimal::new(24, 0));
            assert_eq!(pump.cad_file.as_deref(), Some("cad/pump-mount.mesh"));
            assert_eq!(
                pump.cad_digest.as_deref(),
                Some(report.cad_digests["cad/pump-mount.mesh"].as_str())
            );

            // PM-0001 BOM has 5 lines with exact Decimal quantities
            let bom = MasterStore::get::<BomRecord>(conn, "BOM-SHOP-1-PM-0001-A")?.unwrap().data;
            assert_eq!(bom.lines.len(), 5);
            let screw_line = bom
                .lines
                .iter()
                .find(|l| l.component_item_id.as_str() == "PM-0005")
                .unwrap();
            assert_eq!(screw_line.qty_per, Decimal::from(2));
            Ok(())
        })
        .unwrap();

        // 4. Add private financial fields in Books, then re-sync CAD: private fields MUST be preserved!
        db.with_writer_tx(|tx| {
            let mut stored = MasterStore::get::<ItemRecord>(tx, "PM-0004")?.unwrap();
            stored.data.default_sell_price = Decimal::new(4999, 2);
            stored.data.revenue_account = Some(AccountCode::new("4000"));
            stored.data.cogs_account = Some(AccountCode::new("5000"));
            MasterStore::update(tx, &stored.data, stored.version)?;
            Ok(())
        })
        .unwrap();

        let resync = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();
        assert_eq!(resync.items_created, 0);
        assert_eq!(resync.items_updated, 0, "idempotent re-sync must not clobber or dirty unchanged items");
        assert_eq!(resync.items_unchanged, 8);
        assert_eq!(resync.boms_unchanged, 2);

        db.with_reader(|conn| {
            let pump = MasterStore::get::<ItemRecord>(conn, "PM-0004")?.unwrap().data;
            assert_eq!(pump.default_sell_price, Decimal::new(4999, 2));
            assert_eq!(pump.revenue_account.as_ref().map(|a| a.as_str()), Some("4000"));
            Ok(())
        })
        .unwrap();
        assert_eq!(before_tree, snapshot_dir_tree(&project_copy));
    }

    #[test]
    fn live_stock_overlay_clears_pm_0004_shortage_8_to_0_and_strictly_excludes_project_q_stock() {
        let store = InMemoryEventStore::new();
        let company = CompanyCode::from("PRIYA01");
        let actor = Actor::system_admin("priya");
        let policy = LedgerPolicy::new(Currency::USD);
        let date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

        // Receive 5× PM-0004 into ProjectQStock(WBS-CUST-99) ONLY -> MUST be strictly excluded from general availability!
        let mut q_req = MovementRequest::goods_receipt_po(
            "PRIYA01",
            "SHOP-1",
            "Q-BIN",
            PartId::from("PM-0004"),
            Qty::new(Decimal::from(5), Unit::Ea),
            Decimal::new(2400, 2),
            date,
            "PO-Q-100",
        );
        q_req.bucket = StockBucket::ProjectQStock(WbsId::from("WBS-CUST-99"));
        q_req.wbs_id = Some(WbsId::from("WBS-CUST-99"));
        LedgerService::post_movement(&store, &actor, &policy, q_req).unwrap();

        let ledger_q_only = StockLedger::project(&store, &company).unwrap();
        let overlay_q = overlay_live_stock_on_materials_for_build(
            &pump_mount_dir(),
            "PRIYA01",
            &ledger_q_only,
            Some("PM-0001"),
            Decimal::from(10),
        )
        .unwrap();

        let pm4_q = overlay_q.part("PM-0004").unwrap();
        assert_eq!(pm4_q.stale_available, Some(Decimal::from(2)));
        assert_eq!(pm4_q.stale_shortage, Decimal::from(8), "stale stock.json shows 10 - 2 = 8 short");
        assert_eq!(pm4_q.excluded_q_stock, Decimal::from(5), "Q-stock must be visible as excluded");
        assert_eq!(pm4_q.live_available, Decimal::ZERO, "ProjectQStock MUST NOT leak into live_available");
        assert_eq!(pm4_q.live_shortage, Decimal::from(10));

        // Now receive 10× PM-0004 into Unrestricted stock in Books/Operations!
        let u_req = MovementRequest::goods_receipt_po(
            "PRIYA01",
            "SHOP-1",
            "SHELF-B",
            PartId::from("PM-0004"),
            Qty::new(Decimal::from(10), Unit::Ea),
            Decimal::new(2400, 2),
            date,
            "PO-2026-0001",
        );
        LedgerService::post_movement(&store, &actor, &policy, u_req).unwrap();

        let ledger_live = StockLedger::project(&store, &company).unwrap();

        // Also test the 3-arg `overlay_live_stock_on_materials` + `.net_for_build(10)` flow!
        let overlay = overlay_live_stock_on_materials(
            &pump_mount_dir(),
            "PRIYA01",
            &ledger_live,
        )
        .unwrap();
        let for_10 = overlay.net_for_build(Decimal::from(10)).unwrap();
        let pm4 = for_10.part("PM-0004").unwrap();

        assert_eq!(pm4.stale_available, Some(Decimal::from(2)));
        assert_eq!(pm4.stale_shortage, Decimal::from(8));
        assert_eq!(pm4.live_available, Decimal::from(10));
        assert_eq!(pm4.excluded_q_stock, Decimal::from(5));
        assert_eq!(pm4.live_shortage, Decimal::ZERO, "receiving 10x PM-0004 MUST immediately clear shortage 8 -> 0!");
        assert_eq!(pm4.shortage_cleared, Decimal::from(8));
    }

    #[test]
    fn cad_folder_resync_preserves_eco_bumped_revision_and_mm02_attributes() {
        let tmp = tempfile::tempdir().unwrap();
        let project_copy = tmp.path().join("pump-mount");
        copy_dir_all(&pump_mount_dir(), &project_copy);

        let db = TenantDb::open_in_memory().unwrap();
        let initial = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();
        assert_eq!(initial.items_created, 8);

        // Simulate ECO implementing Rev B + MM02 updating material_status / purchasing_group / procurement_type.
        db.with_writer_tx(|tx| {
            let mut stored = MasterStore::get::<ItemRecord>(tx, "PM-0001")?.unwrap();
            stored.data.revision = Some(Revision::new("Rev B"));
            stored.data.material_status = Some("01".to_string());
            stored.data.purchasing_group = Some("PG2".to_string());
            stored.data.procurement_type = Some("E".to_string());
            MasterStore::update(tx, &stored.data, stored.version)?;
            Ok(())
        })
        .unwrap();

        // Re-syncing the CAD folder MUST preserve the ECO-bumped Rev B and all MM02 attributes.
        let resync = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();
        assert_eq!(resync.items_created, 0);
        assert_eq!(resync.items_updated, 0);
        assert_eq!(resync.items_unchanged, 8);

        db.with_reader(|conn| {
            let item = MasterStore::get::<ItemRecord>(conn, "PM-0001")?.unwrap().data;
            assert_eq!(item.revision.as_ref().map(Revision::as_str), Some("Rev B"));
            assert_eq!(item.material_status.as_deref(), Some("01"));
            assert_eq!(item.purchasing_group.as_deref(), Some("PG2"));
            assert_eq!(item.procurement_type.as_deref(), Some("E"));
            Ok(())
        })
        .unwrap();

        // When parts.json explicitly specifies an older revision ("Rev A"), Rev B MUST STILL win.
        let parts_path = project_copy.join("parts.json");
        let raw_parts = std::fs::read_to_string(&parts_path).unwrap();
        let mut parts_json: serde_json::Value = serde_json::from_str(&raw_parts).unwrap();
        if let Some(arr) = parts_json.get_mut("parts").and_then(|v| v.as_array_mut()) {
            for entry in arr.iter_mut() {
                if entry.get("id").and_then(|v| v.as_str()) == Some("PM-0001") {
                    entry.as_object_mut().unwrap().insert("revision".into(), serde_json::json!("Rev A"));
                }
            }
        }
        std::fs::write(&parts_path, serde_json::to_string_pretty(&parts_json).unwrap()).unwrap();

        let resync_older = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();
        assert_eq!(resync_older.items_updated, 0);
        db.with_reader(|conn| {
            let item = MasterStore::get::<ItemRecord>(conn, "PM-0001")?.unwrap().data;
            assert_eq!(item.revision.as_ref().map(Revision::as_str), Some("Rev B"));
            assert_eq!(item.material_status.as_deref(), Some("01"));
            Ok(())
        })
        .unwrap();

        // When parts.json explicitly advances revision to "Rev C", re-sync updates revision to "Rev C"
        // while still preserving MM02 attributes.
        if let Some(arr) = parts_json.get_mut("parts").and_then(|v| v.as_array_mut()) {
            for entry in arr.iter_mut() {
                if entry.get("id").and_then(|v| v.as_str()) == Some("PM-0001") {
                    entry.as_object_mut().unwrap().insert("revision".into(), serde_json::json!("Rev C"));
                }
            }
        }
        std::fs::write(&parts_path, serde_json::to_string_pretty(&parts_json).unwrap()).unwrap();

        let resync_newer = sync_cad_project_to_tenant_db(&project_copy, "PRIYA01", "SHOP-1", &db).unwrap();
        assert_eq!(resync_newer.items_updated, 1);
        db.with_reader(|conn| {
            let item = MasterStore::get::<ItemRecord>(conn, "PM-0001")?.unwrap().data;
            assert_eq!(item.revision.as_ref().map(Revision::as_str), Some("Rev C"));
            assert_eq!(item.material_status.as_deref(), Some("01"));
            assert_eq!(item.purchasing_group.as_deref(), Some("PG2"));
            assert_eq!(item.procurement_type.as_deref(), Some("E"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sync_rejects_released_bom_mutation_and_updates_draft_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("bom-protect");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("bomcad.toml"),
            "name = \"BOM Protect\"\nid = \"bom-protect\"\n[costs]\ncurrency = \"USD\"\n",
        )
        .unwrap();
        let write_parts = |rel_qty: i64, draft_qty: i64| {
            let doc = serde_json::json!({
                "schema": 1,
                "roots": ["ASM-REL"],
                "parts": [
                    {
                        "id": "ASM-REL",
                        "name": "Released Assembly",
                        "kind": "assembly",
                        "bom": [{ "part": "CMP-1", "quantity": rel_qty }]
                    },
                    {
                        "id": "ASM-DRAFT",
                        "name": "Draft Assembly",
                        "kind": "assembly",
                        "revision": "DRAFT",
                        "bom": [{ "part": "CMP-1", "quantity": draft_qty }]
                    },
                    {
                        "id": "CMP-1",
                        "name": "M6 Bolt",
                        "kind": "bought",
                        "buy": [{ "from": "Hardware Co", "price": 0.5 }]
                    }
                ]
            });
            std::fs::write(proj.join("parts.json"), serde_json::to_string_pretty(&doc).unwrap())
                .unwrap();
        };
        write_parts(2, 1);

        let db = TenantDb::open_in_memory().unwrap();
        let first = sync_cad_project_to_tenant_db(&proj, "US01", "SHOP-1", &db).unwrap();
        assert_eq!(first.boms_created, 2);

        // Mark ASM-REL BOM effective in the past so it is treated as released.
        db.with_writer_tx(|tx| {
            let mut stored = MasterStore::get::<BomRecord>(tx, "BOM-SHOP-1-ASM-REL-A")?.unwrap();
            stored.data.valid_from = Some(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
            MasterStore::update(tx, &stored.data, stored.version)?;
            Ok(())
        })
        .unwrap();

        // Updating the draft BOM succeeds while the released BOM is unchanged.
        write_parts(2, 4);
        let draft_upd = sync_cad_project_to_tenant_db(&proj, "US01", "SHOP-1", &db).unwrap();
        assert_eq!(draft_upd.boms_updated, 1);
        assert_eq!(draft_upd.boms_unchanged, 1);

        // Attempting to change the released BOM fails with a conflict and preserves SQLite state.
        write_parts(6, 4);
        let erp_err = sync_cad_project_to_tenant_db(&proj, "US01", "SHOP-1", &db)
            .expect_err("released BOM overwrite should fail");
        assert!(matches!(erp_err, ErpError::ConcurrencyConflict { .. }));

        let svc_err = sync_cad_project_to_tenant_db_checked(&proj, "US01", "SHOP-1", &db)
            .expect_err("checked sync should return Conflict");
        assert!(
            matches!(svc_err, service::CadServiceError::Conflict(ref msg) if msg.contains("ECO")),
            "unexpected error: {svc_err:?}"
        );

        db.with_reader(|conn| {
            let rel = MasterStore::get::<BomRecord>(conn, "BOM-SHOP-1-ASM-REL-A")?.unwrap();
            assert_eq!(rel.version, 2);
            assert_eq!(rel.data.lines[0].qty_per, Decimal::from(2));
            let draft = MasterStore::get::<BomRecord>(conn, "BOM-SHOP-1-ASM-DRAFT-DRAFT")?.unwrap();
            assert_eq!(draft.version, 2);
            assert_eq!(draft.data.lines[0].qty_per, Decimal::from(4));
            Ok(())
        })
        .unwrap();
    }
}

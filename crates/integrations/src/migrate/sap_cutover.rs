#![forbid(unsafe_code)]
//! SAP `LTMC` (Legacy Transfer Migration Cockpit) multi-plant cutover importer wrapping
//! `bomcad_sap_bridge::ltmc` and extending it with `KNA1` (Customer Master), `MARD`
//! (Storage Location Opening Stock Balances with `MBEW` valuation tie-out), and automatic
//! multi-plant `PlantRecord` registration.
//!
//! Supports both:
//! - Directory-based cutovers (`import_dir`, used by CLI `bomcad migrate sap`)
//! - In-memory CSV/JSON table-map cutovers (`import_tables`, used by HTTP `/api/v2/tenants/{tenant}/migrations/sap`
//!   so HTTP callers never supply host filesystem paths)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bomcad_erp_core::{
    CompanyCode, Currency, CustomerId, ErpError, ErpResult, EventEnvelope, EventId, EventStore,
    PlantId,
};
use bomcad_master::{
    BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord, MasterEntity,
    MasterStore, MrpLotSizing, MrpType, PirBreak, PlanningStrategy, PlantMrpSettings, PlantRecord,
    PostalAddress, RoutingOpRecord, RoutingRecord, SpecialProcurement, VendorRecord,
    WorkCenterRecord,
};
use bomcad_platform_db::TenantDb;
use bomcad_sap_bridge::{
    AuditSummary, LtmcBomRecord, LtmcCutoverOptions, LtmcItemKind, LtmcItemRecord, LtmcLotSizing,
    LtmcMrpType, LtmcPlanningStrategy, LtmcPlantMrpSettings, LtmcPostalAddress, LtmcRoutingRecord,
    LtmcSkippedRecord, LtmcSpecialProcurement, LtmcVendorRecord, LtmcWorkCenterRecord, MardRow,
    ShadowAnomaly, canonical_sku_key, stage_sap_ltmc_cutover,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const SAP_MIGRATION_WRITER_ID: &str = "sap-ltmc-migrator";

const ALLOWED_S4_TABLES: &[&str] = &[
    "MARA", "MARC", "MBEW", "STKO", "STPO", "PLKO", "PLPO", "CRHD", "LFA1", "KNA1", "EINA", "MARD",
];
const ALLOWED_B1_TABLES: &[&str] = &["OITM", "OITT", "ITT1", "OCRD"];

/// Configuration options for [`SapCutoverImporter`].
#[derive(Debug, Clone)]
pub struct SapCutoverOptions {
    pub company: String,
    pub default_plant: String,
    pub currency: Currency,
    /// When `false` (default), runs full parsing, shadow-diff pre-check, and valuation tie-out with 0 writes.
    pub commit: bool,
    pub allow_warnings: bool,
    pub skip_blocked_entities: bool,
    pub as_of_date: Option<NaiveDate>,
    pub actor_id: String,
}

impl Default for SapCutoverOptions {
    fn default() -> Self {
        Self {
            company: "US01".to_string(),
            default_plant: "US-01".to_string(),
            currency: Currency::USD,
            commit: false,
            allow_warnings: true,
            skip_blocked_entities: false,
            as_of_date: None,
            actor_id: "migration".to_string(),
        }
    }
}

impl SapCutoverOptions {
    /// Parses an ISO `YYYY-MM-DD` effective date string into `self.as_of_date`.
    pub fn with_as_of_iso(mut self, iso_date: &str) -> ErpResult<Self> {
        let parsed = NaiveDate::parse_from_str(iso_date.trim(), "%Y-%m-%d").map_err(|_| {
            ErpError::Validation(format!(
                "invalid date '{iso_date}'; expected YYYY-MM-DD"
            ))
        })?;
        self.as_of_date = Some(parsed);
        Ok(self)
    }
}

/// Per-entity row counts for SAP cutover staging, creation, and updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapEntityCounts {
    pub plants: usize,
    pub vendors: usize,
    pub customers: usize,
    pub work_centers: usize,
    pub items: usize,
    pub boms: usize,
    pub routings: usize,
    pub stock_positions: usize,
}

impl SapEntityCounts {
    pub fn total(&self) -> usize {
        self.plants
            + self.vendors
            + self.customers
            + self.work_centers
            + self.items
            + self.boms
            + self.routings
            + self.stock_positions
    }
}

/// Complete dry-run validation & commit report returned by [`SapCutoverImporter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapCutoverReport {
    pub company: CompanyCode,
    pub default_plant: PlantId,
    pub plants_discovered: Vec<String>,
    pub commit_requested: bool,
    pub committed: bool,
    pub blocked: bool,
    pub s4_tables_loaded: Vec<String>,
    pub b1_tables_loaded: Vec<String>,
    pub precheck_summary: AuditSummary,
    pub staged_counts: SapEntityCounts,
    pub imported_counts: SapEntityCounts,
    pub updated_counts: SapEntityCounts,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_stock_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_stock_value: Decimal,
    pub currency: Currency,
    pub tie_out_balanced: bool,
    pub blocking_errors: Vec<String>,
    pub warnings: Vec<String>,
    pub ltmc_blocking_errors: Vec<ShadowAnomaly>,
    pub ltmc_warnings: Vec<ShadowAnomaly>,
    pub skipped_records: Vec<LtmcSkippedRecord>,
}

/// SAP `KNA1` (Customer Master General Data) CSV/JSON row.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Kna1Row {
    #[serde(rename = "KUNNR", default)]
    kunnr: String,
    #[serde(rename = "NAME1", default)]
    name1: String,
    #[serde(rename = "LAND1", default)]
    land1: String,
    #[serde(rename = "ORT01", default)]
    ort01: String,
    #[serde(rename = "REGIO", default)]
    regio: String,
    #[serde(rename = "PSTLZ", default)]
    pstlz: String,
    #[serde(rename = "STRAS", default)]
    stras: String,
    #[serde(rename = "SMTP_ADDR", default)]
    smtp_addr: String,
    #[serde(rename = "TELF1", default)]
    telf1: String,
    #[serde(rename = "ZTERM", default)]
    zterm: String,
    #[serde(rename = "KLIMK", default)]
    klimk: String,
    #[serde(rename = "STCD1", alias = "STCEG", default)]
    stcd1: String,
}

/// SAP `MARD` normalized opening stock balance entry ready for `stock.received` projection.
#[derive(Debug, Clone)]
struct StagedStockPosition {
    matnr: String,
    plant: String,
    sloc: String,
    bucket: &'static str,
    qty: Decimal,
    unit_cost: Decimal,
    value: Decimal,
}

/// RAII temporary staging directory for in-memory table maps (zero external crate dependencies).
struct ScopedStagingDir {
    path: PathBuf,
}

impl ScopedStagingDir {
    fn create() -> ErpResult<Self> {
        let dir = std::env::temp_dir().join(format!("bomcad-ltmc-stage-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedStagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// SAP `LTMC` Multi-Plant Cutover Importer supporting dry-run validation & transactional commit
/// directly into `TenantDb` + `MasterStore`.
pub struct SapCutoverImporter;

impl SapCutoverImporter {
    /// Imports SAP S/4HANA (`s4_dir`) and optional SAP B1 (`b1_dir`) CSV/JSON directories.
    pub fn import_dir(
        s4_dir: Option<&Path>,
        b1_dir: Option<&Path>,
        db: &TenantDb,
        options: &SapCutoverOptions,
    ) -> ErpResult<SapCutoverReport> {
        let ltmc_opts = LtmcCutoverOptions {
            allow_warnings: options.allow_warnings,
            skip_blocked_entities: options.skip_blocked_entities,
            dry_run: !options.commit,
            as_of_date: options.as_of_date,
            functional_currency: options.currency,
        };

        let (bundle, ltmc_report) = stage_sap_ltmc_cutover(
            s4_dir,
            b1_dir,
            &options.company,
            &options.default_plant,
            &ltmc_opts,
        )?;

        let mut s4_tables_loaded = ltmc_report.s4_tables_loaded.clone();
        let b1_tables_loaded = ltmc_report.b1_tables_loaded.clone();
        let mut blocking_errors: Vec<String> = ltmc_report
            .blocking_errors
            .iter()
            .map(|a| format!("[{:?}] {}: {}", a.severity, a.record_id, a.description))
            .collect();
        let mut warnings: Vec<String> = ltmc_report
            .warnings
            .iter()
            .map(|a| format!("[{:?}] {}: {}", a.severity, a.record_id, a.description))
            .collect();

        // 1. Parse optional KNA1 (SAP Customer Master) from s4_dir
        let mut customers: Vec<CustomerRecord> = Vec::new();
        if let Some(dir) = s4_dir
            && let Some((tbl, rows)) = load_optional_table::<Kna1Row>(dir, "KNA1")?
        {
            s4_tables_loaded.push(tbl);
            for row in rows {
                let code = row.kunnr.trim();
                if code.is_empty() {
                    warnings.push("KNA1 row skipped: blank KUNNR".to_string());
                    continue;
                }
                let name = if row.name1.trim().is_empty() {
                    code.to_string()
                } else {
                    row.name1.trim().to_string()
                };
                let addr = build_postal_address(
                    &row.stras,
                    &row.ort01,
                    &row.regio,
                    &row.pstlz,
                    &row.land1,
                );
                let credit_limit = Decimal::from_str(row.klimk.trim())
                    .ok()
                    .filter(|d| *d > Decimal::ZERO);
                customers.push(CustomerRecord {
                    id: CustomerId::new(code),
                    company: ltmc_report.company.clone(),
                    code: code.to_string(),
                    name,
                    email: non_empty(&row.smtp_addr),
                    phone: non_empty(&row.telf1),
                    sms_opt_in: false,
                    billing_address: addr.clone(),
                    shipping_address: addr,
                    payment_terms_days: parse_sap_zterm_days(&row.zterm),
                    credit_limit,
                    tax_exempt: false,
                    exemption_cert_no: non_empty(&row.stcd1),
                    saved_payment_ref: None,
                    properties: Vec::new(),
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: Vec::new(),
                    customer_tier: None,
                    price_list_id: None,
                });
            }
        }

        // 2. Parse optional MARD (SAP Storage Location Opening Stock Balances) & tie out with MBEW/item costs
        let cost_by_sku: BTreeMap<String, Decimal> = bundle
            .items
            .iter()
            .map(|i| (canonical_sku_key(i.id.as_str()), i.standard_unit_cost_6dp))
            .collect();
        let mut stock_positions: Vec<StagedStockPosition> = Vec::new();
        let mut total_stock_qty = Decimal::ZERO;
        let mut total_stock_value = Decimal::ZERO;

        if let Some(dir) = s4_dir
            && let Some((tbl, rows)) = load_optional_table::<MardRow>(dir, "MARD")?
        {
            s4_tables_loaded.push(tbl);
            for row in rows {
                let matnr = row.matnr.trim();
                if matnr.is_empty() {
                    warnings.push("MARD row skipped: blank MATNR".to_string());
                    continue;
                }
                let plant = if row.werks.trim().is_empty() {
                    ltmc_report.plant.as_str().to_string()
                } else {
                    row.werks.trim().to_string()
                };
                let sloc = if row.lgort.trim().is_empty() {
                    "0001".to_string()
                } else {
                    row.lgort.trim().to_string()
                };
                if row.labst < Decimal::ZERO || row.insme < Decimal::ZERO || row.speme < Decimal::ZERO
                {
                    blocking_errors.push(format!(
                        "MARD negative opening stock rejected for material '{matnr}' at plant '{plant}' sloc '{sloc}'"
                    ));
                    continue;
                }
                let unit_cost = cost_by_sku
                    .get(&canonical_sku_key(matnr))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                if unit_cost.is_zero()
                    && (row.labst > Decimal::ZERO
                        || row.insme > Decimal::ZERO
                        || row.speme > Decimal::ZERO)
                {
                    warnings.push(format!(
                        "MARD material '{matnr}' at '{plant}/{sloc}' has no MBEW/EINA standard cost; valued at 0.00"
                    ));
                }

                for (bucket, qty) in [
                    ("unrestricted", row.labst),
                    ("quality_inspection", row.insme),
                    ("blocked", row.speme),
                ] {
                    if qty > Decimal::ZERO {
                        let value = (qty * unit_cost).round_dp(2);
                        total_stock_qty += qty;
                        total_stock_value += value;
                        stock_positions.push(StagedStockPosition {
                            matnr: matnr.to_string(),
                            plant: plant.clone(),
                            sloc: sloc.clone(),
                            bucket,
                            qty,
                            unit_cost,
                            value,
                        });
                    }
                }
            }
        }

        // 3. Discover every distinct plant across MARC/CRHD/STKO/PLKO/MARD + default_plant
        let mut plant_ids: BTreeSet<String> = BTreeSet::new();
        plant_ids.insert(ltmc_report.plant.as_str().to_string());
        for item in &bundle.items {
            for pl in item.plant_mrp.keys() {
                if !pl.trim().is_empty() {
                    plant_ids.insert(pl.clone());
                }
            }
        }
        for wc in &bundle.work_centers {
            plant_ids.insert(wc.plant_id.as_str().to_string());
        }
        for bom in &bundle.boms {
            plant_ids.insert(bom.plant_id.as_str().to_string());
        }
        for rtg in &bundle.routings {
            plant_ids.insert(rtg.plant_id.as_str().to_string());
        }
        for sp in &stock_positions {
            plant_ids.insert(sp.plant.clone());
        }

        let plants: Vec<PlantRecord> = plant_ids
            .iter()
            .map(|pid| PlantRecord {
                plant_id: PlantId::new(pid),
                company: ltmc_report.company.clone(),
                name: format!("SAP Plant {pid}"),
                address: PostalAddress::default(),
                country_iso2: infer_country_from_plant(pid),
                timezone: "UTC".to_string(),
                calendar_code: "STD-5D".to_string(),
            })
            .collect();

        let blocked = ltmc_report.blocked || !blocking_errors.is_empty();
        let staged_counts = SapEntityCounts {
            plants: plants.len(),
            vendors: bundle.vendors.len(),
            customers: customers.len(),
            work_centers: bundle.work_centers.len(),
            items: bundle.items.len(),
            boms: bundle.boms.len(),
            routings: bundle.routings.len(),
            stock_positions: stock_positions.len(),
        };

        let mut report = SapCutoverReport {
            company: ltmc_report.company.clone(),
            default_plant: ltmc_report.plant.clone(),
            plants_discovered: plant_ids.into_iter().collect(),
            commit_requested: options.commit,
            committed: false,
            blocked,
            s4_tables_loaded,
            b1_tables_loaded,
            precheck_summary: ltmc_report.precheck_summary,
            staged_counts,
            imported_counts: SapEntityCounts::default(),
            updated_counts: SapEntityCounts::default(),
            total_stock_qty: total_stock_qty.normalize(),
            total_stock_value: total_stock_value.round_dp(2),
            currency: options.currency,
            tie_out_balanced: !blocked,
            blocking_errors,
            warnings,
            ltmc_blocking_errors: ltmc_report.blocking_errors,
            ltmc_warnings: ltmc_report.warnings,
            skipped_records: ltmc_report.skipped_records,
        };

        if !options.commit || report.blocked {
            return Ok(report);
        }

        // 4. Transactional commit of all master entities into MasterStore inside ONE BEGIN IMMEDIATE tx.
        let (mut imported, mut updated) = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let mut imp = SapEntityCounts::default();
            let mut upd = SapEntityCounts::default();

            macro_rules! upsert_sap_rec {
                ($ty:ty, $rec:expr, $field:ident) => {{
                    if let Some(existing) = MasterStore::get::<$ty>(tx, $rec.entity_id())? {
                        if existing.status == "archived" {
                            let new_ver = MasterStore::restore(
                                tx,
                                <$ty as MasterEntity>::KIND,
                                $rec.entity_id(),
                                existing.version,
                            )?;
                            MasterStore::update(tx, $rec, new_ver)?;
                        } else {
                            MasterStore::update(tx, $rec, existing.version)?;
                        }
                        upd.$field += 1;
                    } else {
                        MasterStore::create(tx, $rec)?;
                        imp.$field += 1;
                    }
                }};
            }

            for pl in &plants {
                // Only create new PlantRecords if not already customized; preserve existing metadata.
                if MasterStore::get::<PlantRecord>(tx, pl.plant_id.as_str())?.is_none() {
                    MasterStore::create(tx, pl)?;
                    imp.plants += 1;
                } else {
                    upd.plants += 1;
                }
            }
            for v in &bundle.vendors {
                let rec = to_master_vendor(v);
                upsert_sap_rec!(VendorRecord, &rec, vendors);
            }
            for c in &customers {
                upsert_sap_rec!(CustomerRecord, c, customers);
            }
            for wc in &bundle.work_centers {
                let rec = to_master_work_center(wc);
                upsert_sap_rec!(WorkCenterRecord, &rec, work_centers);
            }
            for item in &bundle.items {
                let rec = to_master_item(item);
                upsert_sap_rec!(ItemRecord, &rec, items);
            }
            for bom in &bundle.boms {
                let rec = to_master_bom(bom);
                upsert_sap_rec!(BomRecord, &rec, boms);
            }
            for rtg in &bundle.routings {
                let rec = to_master_routing(rtg);
                upsert_sap_rec!(RoutingRecord, &rec, routings);
            }

            Ok((imp, upd))
        })?;

        // 5. Append idempotent opening MARD stock receipt events into TenantDb (updating proj_stock_positions).
        if !stock_positions.is_empty() {
            let mut envelopes = Vec::with_capacity(stock_positions.len());
            for sp in &stock_positions {
                let mut ev = EventEnvelope::new(
                    report.company.clone(),
                    Some(PlantId::new(&sp.plant)),
                    &options.actor_id,
                    SAP_MIGRATION_WRITER_ID,
                    "stock",
                    sp.matnr.clone(),
                    "stock.received",
                    json!({
                        "revision": "A",
                        "source": "sap_ltmc_mard",
                        "unit_cost": sp.unit_cost.to_string(),
                        "layer_deltas": [{
                            "stock_key": {
                                "company": report.company.as_str(),
                                "plant": sp.plant,
                                "storage_location": sp.sloc,
                                "part_id": sp.matnr,
                                "bucket": { "kind": sp.bucket },
                                "lot_id": null,
                                "serial_no": null
                            },
                            "qty_delta": sp.qty.to_string(),
                            "value_delta": sp.value.to_string(),
                            "currency": options.currency.as_str()
                        }]
                    }),
                );
                let det_key = format!("{}|{}|{}|{}", sp.plant, sp.sloc, sp.matnr, sp.bucket);
                ev.id = deterministic_event_id("sap-mard", report.company.as_str(), &det_key);
                envelopes.push(ev);
            }
            let appended = db.append(&envelopes)?.len();
            imported.stock_positions = appended;
            updated.stock_positions = stock_positions.len().saturating_sub(appended);
        }

        report.imported_counts = imported;
        report.updated_counts = updated;
        report.committed = true;
        Ok(report)
    }

    /// Imports SAP S/4HANA and optional SAP B1 table maps (`"MARA.csv"` / `"MARA"` -> CSV or JSON text)
    /// into `db` via an isolated temporary staging directory with strict table-name allowlisting.
    pub fn import_tables(
        s4_tables: &BTreeMap<String, String>,
        b1_tables: &BTreeMap<String, String>,
        db: &TenantDb,
        options: &SapCutoverOptions,
    ) -> ErpResult<SapCutoverReport> {
        if s4_tables.is_empty() && b1_tables.is_empty() {
            return Err(ErpError::Validation(
                "SAP LTMC cutover requires at least one table in s4_tables or b1_tables".into(),
            ));
        }

        let staging = ScopedStagingDir::create()?;
        let s4_path = if !s4_tables.is_empty() {
            let dir = staging.path().join("s4");
            fs::create_dir_all(&dir)?;
            write_allowlisted_tables(&dir, s4_tables, ALLOWED_S4_TABLES)?;
            Some(dir)
        } else {
            None
        };
        let b1_path = if !b1_tables.is_empty() {
            let dir = staging.path().join("b1");
            fs::create_dir_all(&dir)?;
            write_allowlisted_tables(&dir, b1_tables, ALLOWED_B1_TABLES)?;
            Some(dir)
        } else {
            None
        };

        Self::import_dir(s4_path.as_deref(), b1_path.as_deref(), db, options)
    }
}

fn write_allowlisted_tables(
    dir: &Path,
    tables: &BTreeMap<String, String>,
    allowlist: &[&str],
) -> ErpResult<()> {
    for (raw_name, content) in tables {
        let trimmed = raw_name.trim();
        if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
            return Err(ErpError::Validation(format!(
                "invalid SAP table name '{raw_name}': path separators are not allowed"
            )));
        }
        let (stem, explicit_ext) = match trimmed.rsplit_once('.') {
            Some((s, ext)) => (s.trim(), Some(ext.trim().to_ascii_lowercase())),
            None => (trimmed, None),
        };
        let upper = stem.to_ascii_uppercase();
        if !allowlist.contains(&upper.as_str()) {
            return Err(ErpError::Validation(format!(
                "unsupported SAP LTMC table '{raw_name}'; allowed: {}",
                allowlist.join(", ")
            )));
        }
        let ext = match explicit_ext.as_deref() {
            Some("csv") => "csv",
            Some("json") => "json",
            Some(other) => {
                return Err(ErpError::Validation(format!(
                    "unsupported extension '.{other}' for SAP table '{raw_name}'; expected .csv or .json"
                )));
            }
            None => {
                let first = content.trim_start();
                if first.starts_with('[') || first.starts_with('{') {
                    "json"
                } else {
                    "csv"
                }
            }
        };
        let dest = dir.join(format!("{upper}.{ext}"));
        fs::write(&dest, content)?;
    }
    Ok(())
}

fn load_optional_table<T: serde::de::DeserializeOwned>(
    dir: &Path,
    table: &str,
) -> ErpResult<Option<(String, Vec<T>)>> {
    let upper = table.to_ascii_uppercase();
    let lower = table.to_ascii_lowercase();
    for (fname, is_json) in [
        (format!("{upper}.csv"), false),
        (format!("{lower}.csv"), false),
        (format!("{upper}.json"), true),
        (format!("{lower}.json"), true),
    ] {
        let path = dir.join(&fname);
        if path.is_file() {
            let raw = fs::read_to_string(&path)?;
            let rows = if is_json {
                parse_json_table_rows::<T>(&raw)
            } else {
                parse_csv_table_rows::<T>(&raw)
            }
            .map_err(|e| {
                ErpError::Validation(format!(
                    "failed to parse SAP table '{fname}': {e}"
                ))
            })?;
            return Ok(Some((upper, rows)));
        }
    }
    Ok(None)
}

fn parse_csv_table_rows<T: serde::de::DeserializeOwned>(raw: &str) -> Result<Vec<T>, String> {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(clean.as_bytes());
    let mut out = Vec::new();
    for row in rdr.deserialize::<T>() {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

fn parse_json_table_rows<T: serde::de::DeserializeOwned>(raw: &str) -> Result<Vec<T>, String> {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<T>>(clean).map_err(|e| e.to_string())
}

fn deterministic_event_id(namespace: &str, company: &str, key: &str) -> EventId {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(b":");
    hasher.update(company.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EventId::from_uuid(Uuid::from_bytes(bytes))
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn build_postal_address(
    street: &str,
    city: &str,
    state: &str,
    postal: &str,
    country: &str,
) -> Option<PostalAddress> {
    if street.trim().is_empty()
        && city.trim().is_empty()
        && postal.trim().is_empty()
        && country.trim().is_empty()
    {
        return None;
    }
    Some(PostalAddress {
        street: street.trim().to_string(),
        street2: None,
        city: city.trim().to_string(),
        state: state.trim().to_string(),
        postal_code: postal.trim().to_string(),
        country_iso2: if country.trim().is_empty() {
            "US".to_string()
        } else {
            country.trim().to_ascii_uppercase()
        },
    })
}

fn parse_sap_zterm_days(zterm: &str) -> u16 {
    let digits: String = zterm.chars().filter(char::is_ascii_digit).collect();
    digits.parse::<u16>().unwrap_or(30)
}

fn infer_country_from_plant(plant: &str) -> String {
    let upper = plant.trim().to_ascii_uppercase();
    if upper.len() >= 2 && upper.as_bytes()[..2].iter().all(u8::is_ascii_alphabetic) {
        upper[..2].to_string()
    } else {
        "US".to_string()
    }
}

// ============================================================================
// Canonical LtmcMasterBundle -> bomcad_master Record Conversions
// ============================================================================

fn to_master_address(a: &LtmcPostalAddress) -> PostalAddress {
    PostalAddress {
        street: a.street.clone(),
        street2: None,
        city: a.city.clone(),
        state: a.state.clone(),
        postal_code: a.postal_code.clone(),
        country_iso2: a.country_iso2.clone(),
    }
}

fn to_master_vendor(v: &LtmcVendorRecord) -> VendorRecord {
    VendorRecord {
        id: v.id.clone(),
        company: v.company.clone(),
        code: v.code.clone(),
        name: v.name.clone(),
        email: v.email.clone(),
        phone: v.phone.clone(),
        address: v.address.as_ref().map(to_master_address),
        currency: v.currency,
        payment_terms_days: v.payment_terms_days,
        tax_id_tin: v.tax_id_tin.clone(),
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: None,
        is_subcontractor: v.is_subcontractor,
        intercompany_partner: v.intercompany_partner.clone(),
    }
}

fn to_master_work_center(wc: &LtmcWorkCenterRecord) -> WorkCenterRecord {
    WorkCenterRecord {
        id: wc.id.clone(),
        company: wc.company.clone(),
        plant_id: wc.plant_id.clone(),
        code: wc.code.clone(),
        name: wc.name.clone(),
        daily_capacity_minutes: wc.daily_capacity_minutes,
        shifts_per_day: wc.shifts_per_day,
        machine_count: 1,
        labor_rate_per_hr: wc.labor_rate_per_hr,
        machine_overhead_rate_per_hr: wc.machine_overhead_rate_per_hr,
        setup_rate_per_hr: None,
        alternate_wc_id: wc.alternate_wc_id.clone(),
        equipment_ids: Vec::new(),
    }
}

fn to_master_plant_mrp(m: &LtmcPlantMrpSettings) -> PlantMrpSettings {
    PlantMrpSettings {
        mrp_type: match m.mrp_type {
            LtmcMrpType::PD => MrpType::PD,
            LtmcMrpType::VB => MrpType::VB,
            LtmcMrpType::ND => MrpType::ND,
        },
        mrp_controller: m.mrp_controller.clone(),
        planning_strategy: match m.planning_strategy {
            LtmcPlanningStrategy::MakeToStock10 => PlanningStrategy::MakeToStock10,
            LtmcPlanningStrategy::MakeToOrder20 => PlanningStrategy::MakeToOrder20,
            LtmcPlanningStrategy::PlanningWithFinalAssembly40 => {
                PlanningStrategy::PlanningWithFinalAssembly40
            }
        },
        lot_sizing: match m.lot_sizing {
            LtmcLotSizing::EX => MrpLotSizing::EX,
            LtmcLotSizing::FX => MrpLotSizing::FX,
            LtmcLotSizing::HB => MrpLotSizing::HB,
            LtmcLotSizing::MB => MrpLotSizing::MB,
            LtmcLotSizing::WB => MrpLotSizing::WB,
            LtmcLotSizing::PK => MrpLotSizing::PK,
        },
        fixed_lot_size: m.fixed_lot_size,
        min_lot_size: m.min_lot_size,
        max_lot_size: m.max_lot_size,
        max_stock_level: None,
        reorder_point: None,
        rounding_value: m.rounding_value,
        planning_calendar: None,
        safety_stock: m.safety_stock,
        safety_time_days: m.safety_time_days,
        gr_processing_days: m.gr_processing_days,
        planning_time_fence_days: m.planning_time_fence_days,
        lead_time_days: m.lead_time_days,
        assembly_scrap_pct: m.assembly_scrap_pct,
        special_procurement: match m.special_procurement {
            LtmcSpecialProcurement::None => SpecialProcurement::None,
            LtmcSpecialProcurement::Subcontract30 => SpecialProcurement::Subcontract30,
            LtmcSpecialProcurement::StoTransfer40 => SpecialProcurement::StoTransfer40,
            LtmcSpecialProcurement::Phantom50 => SpecialProcurement::Phantom50,
        },
        source_plant: m.source_plant.clone(),
        discontinuation_date: m.discontinuation_date,
        followup_item_id: m.followup_item_id.clone(),
        approved_substitutes: Vec::new(),
        preferred_vendor_id: m.preferred_vendor_id.clone(),
        pir_price_breaks: m
            .pir_price_breaks
            .iter()
            .map(|p| PirBreak {
                min_qty: p.min_qty,
                unit_price_6dp: p.unit_price_6dp,
                currency: p.currency,
                lead_time_days: p.lead_time_days,
            })
            .collect(),
        purchasing_group: None,
        procurement_type: None,
        material_status: None,
        ..PlantMrpSettings::default()
    }
}

fn to_master_item(i: &LtmcItemRecord) -> ItemRecord {
    let plant_mrp: BTreeMap<String, PlantMrpSettings> = i
        .plant_mrp
        .iter()
        .map(|(k, v)| (k.clone(), to_master_plant_mrp(v)))
        .collect();
    ItemRecord {
        id: i.id.clone(),
        company: i.company.clone(),
        sku: i.sku.clone(),
        name: i.name.clone(),
        description: i.description.clone(),
        kind: match i.kind {
            LtmcItemKind::Manufactured => ItemKind::Manufactured,
            LtmcItemKind::Purchased => ItemKind::Purchased,
            LtmcItemKind::RawBarStock => ItemKind::RawBarStock,
            LtmcItemKind::Service => ItemKind::Service,
            LtmcItemKind::NonInventory => ItemKind::NonInventory,
            LtmcItemKind::Phantom => ItemKind::Phantom,
        },
        base_unit: i.base_unit,
        uom_conversions: Vec::new(),
        standard_unit_cost_6dp: i.standard_unit_cost_6dp,
        default_sell_price: i.default_sell_price,
        revenue_account: None,
        cogs_account: None,
        inventory_account: None,
        service_tax_category: None,
        cad_part_id: None,
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: None,
        plant_mrp,
        revision: None,
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    }
}

fn to_master_bom(b: &LtmcBomRecord) -> BomRecord {
    BomRecord {
        id: b.id.clone(),
        company: b.company.clone(),
        plant_id: b.plant_id.clone(),
        parent_item_id: b.parent_item_id.clone(),
        revision: b.revision.clone(),
        alt_bom: b.alt_bom.clone(),
        valid_from: b.valid_from,
        valid_to: b.valid_to,
        base_qty: b.base_qty,
        lines: b
            .lines
            .iter()
            .map(|l| BomLineRecord {
                component_item_id: l.component_item_id.clone(),
                qty_per: l.qty_per,
                unit: l.unit,
                fixed_qty: false,
                component_scrap_pct: l.component_scrap_pct,
                is_phantom: l.is_phantom,
                operation_seq: l.operation_seq,
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            })
            .collect(),
    }
}

fn to_master_routing(r: &LtmcRoutingRecord) -> RoutingRecord {
    RoutingRecord {
        id: r.id.clone(),
        company: r.company.clone(),
        plant_id: r.plant_id.clone(),
        item_id: r.item_id.clone(),
        revision: r.revision.clone(),
        ops: r
            .ops
            .iter()
            .map(|o| RoutingOpRecord {
                op_seq: o.op_seq,
                name: o.name.clone(),
                work_center_id: o.work_center_id.clone(),
                setup_minutes: o.setup_minutes,
                run_minutes_per_unit: o.run_minutes_per_unit,
                is_outside_process: o.is_outside_process,
                subcontract_vendor_id: o.subcontract_vendor_id.clone(),
                outside_min_lot_charge: o.outside_min_lot_charge,
                outside_per_unit_charge: o.outside_per_unit_charge,
                min_send_ahead: None,
                auto_release_on_confirm: false,
                inspection_plan_id: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::VendorId;

    fn sample_multi_plant_s4_tables() -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "MARA.csv".to_string(),
                "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\n\
                 VT-MCR-800,FERT,EA,VoltTrack 800mm Heavy Reel,92.0,KG\n\
                 VT-MOTOR-132,ROH,EA,IEC132 Geared Motor,24.0,KG\n"
                    .to_string(),
            ),
            (
                "MARC.csv".to_string(),
                "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,BSTFE,BSTMI,BSTMA,BSTRF,PLIFZ,EISBE,SHZET,WEBAZ,FXHOR,AUSSS,BESKZ,SOBSL\n\
                 VT-MCR-800,US-01,PD,M01,20,EX,,1,20,1,15,2,2,1,10,1.0,E,\n\
                 VT-MOTOR-132,US-01,PD,B01,10,FX,10,5,50,5,21,8,4,2,14,0.5,F,\n\
                 VT-MOTOR-132,DE-01,PD,B02,10,EX,,1,100,1,14,4,2,1,7,0.0,F,\n"
                    .to_string(),
            ),
            (
                "MBEW.csv".to_string(),
                "MATNR,BWKEY,VPRSV,STPRS,VERPR,PEINH,WAERS\n\
                 VT-MCR-800,US-01,S,4200.00,4200.00,1,USD\n\
                 VT-MOTOR-132,US-01,S,1240.00,1240.00,1,USD\n"
                    .to_string(),
            ),
            (
                "STKO.csv".to_string(),
                "STLNR,MATNR,WERKS,STLAN,STLAL,BMENG,BMEIN,DATUV,DATUB\n\
                 BOM-800,VT-MCR-800,US-01,1,01,1,EA,2026-01-01,2030-12-31\n"
                    .to_string(),
            ),
            (
                "STPO.csv".to_string(),
                "STLNR,MATNR,IDNRK,MENGE,MEINS,DUMPS,DATUV,DATUB,POSNR,WERKS\n\
                 BOM-800,VT-MCR-800,VT-MOTOR-132,1,EA,,2026-01-01,2030-12-31,0010,US-01\n"
                    .to_string(),
            ),
            (
                "CRHD.csv".to_string(),
                "ARBPL,WERKS,KTEXT,DAILY_CAP_MIN,SHIFTS,LABOR_RATE,MACHINE_RATE\n\
                 WC-ASM-01,US-01,Drive Assembly Bay,480,1,85.00,40.00\n"
                    .to_string(),
            ),
            (
                "PLKO.csv".to_string(),
                "PLNNR,PLNAL,MATNR,WERKS,KTEXT\n\
                 RTG-800,01,VT-MCR-800,US-01,800mm Reel Assembly\n"
                    .to_string(),
            ),
            (
                "PLPO.csv".to_string(),
                "PLNNR,VORNR,ARBPL,VGW01,VGW02,VGE01,VGE02,LTXA1\n\
                 RTG-800,0010,WC-ASM-01,45,120,MIN,MIN,Mount Motor & Drum\n"
                    .to_string(),
            ),
            (
                "LFA1.csv".to_string(),
                "LIFNR,NAME1,LAND1,ORT01,REGIO,PSTLZ,STRAS,WAERS,ZTERM\n\
                 VEND-SEW,SEW-Eurodrive USA,US,Lyman,SC,29365,1295 Spartanburg Hwy,USD,NT30\n"
                    .to_string(),
            ),
            (
                "KNA1.csv".to_string(),
                "KUNNR,NAME1,LAND1,ORT01,REGIO,PSTLZ,STRAS,SMTP_ADDR,TELF1,ZTERM,KLIMK\n\
                 CUST-PORT-LA,Port of Los Angeles Terminals,US,San Pedro,CA,90731,425 S Palos Verdes St,ap@portla.example,310-555-0190,NT45,250000.00\n"
                    .to_string(),
            ),
            (
                "EINA.csv".to_string(),
                "INFNR,MATNR,LIFNR,WERKS,NETPR,PEINH,WAERS,MINBM,APLFZ\n\
                 5300010,VT-MOTOR-132,VEND-SEW,US-01,1240.00,1,USD,5,21\n"
                    .to_string(),
            ),
            (
                "MARD.csv".to_string(),
                "MATNR,WERKS,LGORT,LABST,INSME,SPEME\n\
                 VT-MCR-800,US-01,FG01,3,0,0\n\
                 VT-MOTOR-132,US-01,RAW,10,2,0\n\
                 VT-MOTOR-132,DE-01,RAW,5,0,1\n"
                    .to_string(),
            ),
        ])
    }

    #[test]
    fn multi_plant_sap_ltmc_cutover_dry_run_and_commit_with_mard_stock_and_kna1() {
        let tables = sample_multi_plant_s4_tables();
        let db = TenantDb::open_in_memory().expect("db");

        // 1. Dry-run preview must write ZERO rows.
        let mut opts = SapCutoverOptions {
            company: "US01".to_string(),
            default_plant: "US-01".to_string(),
            currency: Currency::USD,
            commit: false,
            ..Default::default()
        };
        let dry = SapCutoverImporter::import_tables(&tables, &BTreeMap::new(), &db, &opts)
            .expect("dry run");
        assert!(!dry.blocked, "errors={:?}", dry.blocking_errors);
        assert!(!dry.committed);
        assert!(dry.tie_out_balanced);
        assert_eq!(dry.plants_discovered, vec!["DE-01", "US-01"]);
        assert_eq!(dry.staged_counts.plants, 2);
        assert_eq!(dry.staged_counts.vendors, 1);
        assert_eq!(dry.staged_counts.customers, 1);
        assert_eq!(dry.staged_counts.work_centers, 1);
        assert_eq!(dry.staged_counts.items, 2);
        assert_eq!(dry.staged_counts.boms, 1);
        assert_eq!(dry.staged_counts.routings, 1);
        assert_eq!(dry.staged_counts.stock_positions, 5); // 3 unrestricted + 1 QI + 1 blocked
        assert_eq!(dry.total_stock_qty, Decimal::from(21)); // 3 + 10 + 2 + 5 + 1
        // 3 * 4200 + 18 * 1240 = 12600 + 22320 = 34920.00
        assert_eq!(dry.total_stock_value, Decimal::from_str("34920.00").unwrap());
        assert_eq!(db.health_stats().unwrap().event_count, 0);

        // 2. Commit persists all multi-plant master entities + live opening MARD stock positions.
        opts.commit = true;
        let committed = SapCutoverImporter::import_tables(&tables, &BTreeMap::new(), &db, &opts)
            .expect("commit");
        assert!(committed.committed);
        assert!(!committed.blocked);
        assert_eq!(committed.imported_counts.plants, 2);
        assert_eq!(committed.imported_counts.vendors, 1);
        assert_eq!(committed.imported_counts.customers, 1);
        assert_eq!(committed.imported_counts.items, 2);
        assert_eq!(committed.imported_counts.boms, 1);
        assert_eq!(committed.imported_counts.routings, 1);
        assert_eq!(committed.imported_counts.stock_positions, 5);

        db.with_reader(|conn| {
            let de_plant = MasterStore::get::<PlantRecord>(conn, "DE-01")?.expect("DE-01");
            assert_eq!(de_plant.data.country_iso2, "DE");

            let cust = MasterStore::get::<CustomerRecord>(conn, "CUST-PORT-LA")?
                .expect("CUST-PORT-LA");
            assert_eq!(cust.data.payment_terms_days, 45);
            assert_eq!(
                cust.data.credit_limit,
                Some(Decimal::from_str("250000.00").unwrap())
            );

            let motor =
                MasterStore::get::<ItemRecord>(conn, "VT-MOTOR-132")?.expect("VT-MOTOR-132");
            assert!(motor.data.plant_mrp.contains_key("US-01"));
            assert!(motor.data.plant_mrp.contains_key("DE-01"));
            let us_mrp = motor.data.plant_mrp.get("US-01").unwrap();
            assert_eq!(us_mrp.preferred_vendor_id, Some(VendorId::new("VEND-SEW")));
            assert_eq!(us_mrp.pir_price_breaks.len(), 1);
            Ok(())
        })
        .expect("verify MasterStore");

        // Verify live stock projection in TenantDb reflects both plants (and SPEME -> "blocked").
        let positions = db
            .query_stock_positions(&CompanyCode::new("US01"), None, None)
            .expect("stock positions");
        assert_eq!(positions.len(), 5);
        assert!(
            positions.iter().any(|p| p.bucket == "blocked"),
            "expected MARD.SPEME to map to 'blocked' bucket, got: {positions:?}"
        );
        assert!(
            !positions.iter().any(|p| p.bucket == "quarantine"),
            "MARD.SPEME must not map to 'quarantine': {positions:?}"
        );

        // 3. Re-committing is idempotent (0 duplicate stock events appended).
        let rerun = SapCutoverImporter::import_tables(&tables, &BTreeMap::new(), &db, &opts)
            .expect("rerun");
        assert!(rerun.committed);
        assert_eq!(rerun.imported_counts.stock_positions, 0);
        assert_eq!(rerun.updated_counts.stock_positions, 5);
    }

    #[test]
    fn sap_cutover_rejects_path_traversal_and_negative_mard_stock() {
        let db = TenantDb::open_in_memory().expect("db");
        let opts = SapCutoverOptions {
            commit: true,
            ..Default::default()
        };

        let evil = BTreeMap::from([("../MARA.csv".to_string(), "MATNR\nX\n".to_string())]);
        assert!(SapCutoverImporter::import_tables(&evil, &BTreeMap::new(), &db, &opts).is_err());

        let mut bad_mard = sample_multi_plant_s4_tables();
        bad_mard.insert(
            "MARD.csv".to_string(),
            "MATNR,WERKS,LGORT,LABST,INSME,SPEME\nVT-MCR-800,US-01,FG01,-5,0,0\n".to_string(),
        );
        let report = SapCutoverImporter::import_tables(&bad_mard, &BTreeMap::new(), &db, &opts)
            .expect("report");
        assert!(report.blocked);
        assert!(!report.committed);
        assert!(!report.blocking_errors.is_empty());
        assert_eq!(db.health_stats().unwrap().event_count, 0);
    }

    #[test]
    fn sap_cutover_import_dir_handles_s4_and_b1_bundle() {
        let td = tempfile::tempdir().unwrap();
        let s4 = td.path().join("s4");
        let b1 = td.path().join("b1");
        fs::create_dir_all(&s4).unwrap();
        fs::create_dir_all(&b1).unwrap();
        for (name, content) in sample_multi_plant_s4_tables() {
            fs::write(s4.join(name), content).unwrap();
        }
        fs::write(
            b1.join("OITM.csv"),
            "ItemCode,ItemName,InvntryUom,AvgPrice,OnHand,U_CorpMatnr\n\
             MX-KIT-01,Regional Bracket Kit,EA,65.00,12,\n",
        )
        .unwrap();
        fs::write(
            b1.join("OCRD.csv"),
            "CardCode,CardName,CardType,LicTradNum,Currency\n\
             VEND-MX-01,Aceros del Norte SA,S,ADN990101AAA,MXN\n",
        )
        .unwrap();

        let db = TenantDb::open_in_memory().unwrap();
        let opts = SapCutoverOptions {
            company: "US01".to_string(),
            default_plant: "US-01".to_string(),
            commit: true,
            ..Default::default()
        };
        let report = SapCutoverImporter::import_dir(Some(&s4), Some(&b1), &db, &opts)
            .expect("import_dir");
        assert!(report.committed, "errors={:?}", report.blocking_errors);
        assert_eq!(report.imported_counts.vendors, 2); // S/4 LFA1 + B1 OCRD
        assert_eq!(report.imported_counts.items, 3); // 2 S/4 + 1 B1
        assert_eq!(report.imported_counts.customers, 1);
        assert_eq!(report.imported_counts.stock_positions, 5);
    }
}

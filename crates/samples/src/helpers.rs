use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use bomcad_books::{AccountingBasis, BooksWorkspace};
use bomcad_configurator::{Axis, box_solid, cylinder_solid, finalize_scene};
use bomcad_erp_core::{CompanyCode, Currency, ErpError, Unit};
use bomcad_ledger::{InventoryClass, LedgerPolicy, PartValuationConfig, ValuationMethod};
use bomcad_master::{BusinessProfile, CompanyRecord, ItemKind, ItemRecord, MasterStore, has_master_schema};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use rusqlite::params;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{SAMPLE_SEEDER_WRITER, SampleError, SampleResult};

#[derive(Debug, Clone, Serialize)]
pub struct SeededTenantFile {
    pub file_id: String,
    pub filename: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub url: String,
    pub model_url: String,
    pub linked_entity_kind: Option<String>,
    pub linked_entity_id: Option<String>,
}

pub(crate) fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid static decimal literal")
}

/// Returns a recent date clamped to the current calendar year so YTD statements include it.
pub(crate) fn recent_ytd_date(today: NaiveDate, days_ago: i64) -> NaiveDate {
    let ytd_start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
    (today - ChronoDuration::days(days_ago)).max(ytd_start)
}

pub fn parse_business_profile_flex(raw: &str) -> SampleResult<BusinessProfile> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ag_farm" | "farm" | "agriculture" | "farming" | "ranch" | "orchard" | "schedule_f" => {
            Ok(BusinessProfile::AgFarm)
        }
        "local_service" | "service" | "trades" | "field_service" | "lawn_care" | "schedule_c" => {
            Ok(BusinessProfile::LocalService)
        }
        "smb_general" | "smb" | "general" | "general_smb" => Ok(BusinessProfile::SmbGeneral),
        "hardware_d2c" | "hardware" | "d2c" | "electronics" => Ok(BusinessProfile::HardwareD2c),
        "cnc_job_shop" | "cnc" | "job_shop" | "machine_shop" => Ok(BusinessProfile::CncJobShop),
        "enterprise_mfg" | "manufacturing" | "enterprise" | "mfg" => {
            Ok(BusinessProfile::EnterpriseMfg)
        }
        other => other.parse::<BusinessProfile>().map_err(|_| {
            SampleError::Validation(format!(
                "unsupported business_profile '{other}'; expected one of ag_farm, local_service, smb_general, hardware_d2c, cnc_job_shop, enterprise_mfg"
            ))
        }),
    }
}

pub fn default_accounting_basis_for_profile(profile: BusinessProfile) -> AccountingBasis {
    match profile {
        BusinessProfile::AgFarm => AccountingBasis::Cash,
        _ => AccountingBasis::Accrual,
    }
}

pub fn accounting_basis_label(basis: AccountingBasis) -> &'static str {
    match basis {
        AccountingBasis::Cash => "cash",
        AccountingBasis::Accrual => "accrual",
    }
}

pub fn default_area_for_profile(profile: BusinessProfile) -> &'static str {
    match profile {
        BusinessProfile::AgFarm
        | BusinessProfile::LocalService
        | BusinessProfile::SmbGeneral => "books",
        BusinessProfile::HardwareD2c
        | BusinessProfile::CncJobShop
        | BusinessProfile::EnterpriseMfg => "engineering",
    }
}

pub(crate) fn open_books_workspace(
    tenant_dir: &Path,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
) -> SampleResult<BooksWorkspace> {
    let attachments_dir = tenant_dir.join("attachments");
    let company_profile: Option<BusinessProfile> = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.business_profile))
        })?;
    let tenant_profile = company_profile.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    });
    Ok(BooksWorkspace::open_on_tenant_db(
        Arc::clone(db),
        company.clone(),
        attachments_dir,
        tenant_profile,
    )?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn persist_sample_mesh_file(
    tenant_dir: &Path,
    tenant_slug: &str,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    filename: &str,
    bytes: &[u8],
    linked_kind: Option<&str>,
    linked_id: Option<&str>,
) -> SampleResult<SeededTenantFile> {
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let files_dir = tenant_dir.join("files");
    fs::create_dir_all(&files_dir)
        .map_err(|e| ErpError::Storage(format!("creating tenant files directory: {e}")))?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        fs::write(&blob_path, bytes)
            .map_err(|e| ErpError::Storage(format!("writing sample CAD file blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");
    let seq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
    let file_id = format!("FILE-{seq:06}");
    let size_bytes = bytes.len() as i64;
    let now = Utc::now().to_rfc3339();
    let linked_kind_owned = linked_kind.map(ToOwned::to_owned);
    let linked_id_owned = linked_id.map(ToOwned::to_owned);

    db.with_writer_tx(|tx| {
        tx.execute(
            "INSERT INTO tenant_files (file_id, company, filename, mime_type, sha256, size_bytes,
                storage_rel_path, linked_entity_kind, linked_entity_id, uploaded_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                file_id,
                company.as_str(),
                filename,
                "application/octet-stream",
                sha256,
                size_bytes,
                storage_rel_path,
                linked_kind_owned,
                linked_id_owned,
                actor_id,
                now,
            ],
        )?;
        Ok(())
    })?;

    Ok(SeededTenantFile {
        url: format!("/api/tenants/{tenant_slug}/files/{file_id}"),
        model_url: format!("/api/tenants/{tenant_slug}/cad/models/{file_id}"),
        file_id,
        filename: filename.to_string(),
        sha256,
        size_bytes,
        linked_entity_kind: linked_kind_owned,
        linked_entity_id: linked_id_owned,
    })
}

pub fn list_seeded_files_meta(db: &TenantDb, tenant_slug: &str, company: &CompanyCode) -> Vec<Value> {
    db.with_reader(|conn| {
        let mut stmt = conn.prepare(
            "SELECT file_id, filename, sha256, size_bytes, linked_entity_kind, linked_entity_id
             FROM tenant_files
             WHERE company = ?1
             ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![company.as_str()], |r| {
                let file_id: String = r.get(0)?;
                let filename: String = r.get(1)?;
                let sha256: String = r.get(2)?;
                let size_bytes: i64 = r.get(3)?;
                let linked_entity_kind: Option<String> = r.get(4)?;
                let linked_entity_id: Option<String> = r.get(5)?;
                Ok(json!({
                    "file_id": file_id,
                    "filename": filename,
                    "sha256": sha256,
                    "size_bytes": size_bytes,
                    "url": format!("/api/tenants/{tenant_slug}/files/{file_id}"),
                    "model_url": format!("/api/tenants/{tenant_slug}/cad/models/{file_id}"),
                    "linked_entity_kind": linked_entity_kind,
                    "linked_entity_id": linked_entity_id,
                }))
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    })
    .unwrap_or_default()
}

pub(crate) fn build_procedural_mesh_bytes(sample_key: &str) -> SampleResult<Vec<u8>> {
    let (solids, meta) = match sample_key {
        "hardware_d2c" => (
            vec![
                box_solid(
                    "SP-ENC-01_ASA_Enclosure",
                    [-55.0, -38.0, 0.0],
                    [55.0, 38.0, 42.0],
                    Some([0.22, 0.34, 0.48]),
                ),
                box_solid(
                    "SP-PCBA-01_LoRaWAN_Mainboard",
                    [-46.0, -30.0, 8.0],
                    [46.0, 30.0, 11.5],
                    Some([0.13, 0.52, 0.28]),
                ),
                box_solid(
                    "SP-CLAMP-01_6061_Mount_Clamp",
                    [-24.0, -48.0, -14.0],
                    [24.0, 48.0, 0.0],
                    Some([0.74, 0.77, 0.80]),
                ),
                cylinder_solid(
                    "SP-ANT-01_LoRa_Mast",
                    [34.0, 0.0, 68.0],
                    Axis::Z,
                    5.5,
                    52.0,
                    24,
                    Some([0.18, 0.19, 0.22]),
                ),
            ],
            json!({
                "assembly": "SP-UNIT-01",
                "title": "Ranch Water Monitor Assembly",
                "units": "mm",
            }),
        ),
        "cnc_job_shop" => (
            vec![
                box_solid(
                    "RP-MANIFOLD-01_Body_6061T6",
                    [-48.0, -32.0, 0.0],
                    [48.0, 32.0, 64.0],
                    Some([0.72, 0.76, 0.81]),
                ),
                box_solid(
                    "RP-MANIFOLD-01_Mounting_Flange",
                    [-58.0, -38.0, 0.0],
                    [58.0, 38.0, 10.0],
                    Some([0.62, 0.67, 0.73]),
                ),
                cylinder_solid(
                    "RP-MANIFOLD-01_Spool_Boss_A",
                    [-20.0, 0.0, 70.0],
                    Axis::Z,
                    14.5,
                    12.0,
                    24,
                    Some([0.82, 0.64, 0.24]),
                ),
                cylinder_solid(
                    "RP-MANIFOLD-01_Spool_Boss_B",
                    [20.0, 0.0, 70.0],
                    Axis::Z,
                    14.5,
                    12.0,
                    24,
                    Some([0.82, 0.64, 0.24]),
                ),
            ],
            json!({
                "assembly": "RP-MANIFOLD-01",
                "title": "Hydraulic Distribution Manifold Block (6061-T6)",
                "units": "mm",
            }),
        ),
        _ => (
            vec![
                box_solid(
                    "MHC-CAST-01_Valve_Body",
                    [-65.0, -40.0, 0.0],
                    [65.0, 40.0, 72.0],
                    Some([0.36, 0.40, 0.45]),
                ),
                box_solid(
                    "MHC-VALVE_Subplate_Base",
                    [-78.0, -50.0, -14.0],
                    [78.0, 50.0, 0.0],
                    Some([0.55, 0.59, 0.64]),
                ),
                cylinder_solid(
                    "MHC-SOL-01_Proportional_Coil_A",
                    [-85.0, 0.0, 36.0],
                    Axis::X,
                    22.0,
                    40.0,
                    24,
                    Some([0.16, 0.38, 0.68]),
                ),
                cylinder_solid(
                    "MHC-SOL-01_Proportional_Coil_B",
                    [85.0, 0.0, 36.0],
                    Axis::X,
                    22.0,
                    40.0,
                    24,
                    Some([0.16, 0.38, 0.68]),
                ),
                cylinder_solid(
                    "MHC-SPOOL-01_Spool_Cap",
                    [0.0, 0.0, 82.0],
                    Axis::Z,
                    18.0,
                    20.0,
                    24,
                    Some([0.78, 0.79, 0.82]),
                ),
            ],
            json!({
                "assembly": "MHC-VALVE-ASSY",
                "title": "Proportional 4-Way Hydraulic Control Valve",
                "units": "mm",
            }),
        ),
    };

    let built_solids = solids
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ErpError::Storage(format!("generating sample 3D solids failed: {e}")))?;
    let scene = finalize_scene(built_solids, meta)
        .map_err(|e| ErpError::Storage(format!("finalizing sample 3D scene failed: {e}")))?;
    bomcad_io::write_payload(&scene)
        .map_err(|e| ErpError::Storage(format!("serializing sample .mesh payload failed: {e}")))
        .map_err(SampleError::from)
}

pub(crate) fn load_or_generate_hardware_mesh(workspace_root: Option<&Path>) -> SampleResult<Vec<u8>> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = workspace_root {
        candidates.push(root.join("examples/pump-mount/cad/pump-mount.mesh"));
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount/cad/pump-mount.mesh"),
    );
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("examples/pump-mount/cad/pump-mount.mesh"));
    }
    for path in candidates {
        if path.is_file()
            && let Ok(bytes) = fs::read(&path)
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
    }
    build_procedural_mesh_bytes("hardware_d2c")
}

pub(crate) fn build_ledger_policy_for_items(
    company: &CompanyCode,
    items: &[ItemRecord],
) -> LedgerPolicy {
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer(SAMPLE_SEEDER_WRITER)
        .with_company_currency(company.clone(), Currency::USD);
    for item in items {
        let inv_class = match item.kind {
            ItemKind::Manufactured => InventoryClass::FinishedGoods,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory
            | ItemKind::Phantom => InventoryClass::Raw,
        };
        let mut cfg = PartValuationConfig::new(
            item.id.clone(),
            item.base_unit,
            ValuationMethod::Fifo,
            inv_class,
            Currency::USD,
        );
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }
    policy
}

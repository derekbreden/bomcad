#![forbid(unsafe_code)]
//! Sample workspace seeders and live cross-domain tenant overview metrics.

mod ag_farm;
mod bike_shop;
mod cnc_job_shop;
mod enterprise_mfg;
mod hardware_d2c;
mod helpers;
mod local_service;
pub mod overview;

use std::path::Path;
use std::sync::Arc;

use bomcad_erp_core::{Actor, CompanyCode, Currency, ErpError, EventEnvelope, EventStore, Role};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

pub use enterprise_mfg::{build_valve_assy_drawing_pdf_bytes, seed_valve_drawing_balloons};
pub use helpers::{
    SeededTenantFile, accounting_basis_label, default_accounting_basis_for_profile,
    default_area_for_profile, list_seeded_files_meta, parse_business_profile_flex,
};
pub use overview::{TenantOverviewParams, compute_tenant_overview};

pub(crate) const SAMPLE_SEEDER_WRITER: &str = "bomcad-sample-seeder";

#[derive(Debug, Error)]
pub enum SampleError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type SampleResult<T> = Result<T, SampleError>;

/// Request payload for seeding one of the sample workspaces.
#[derive(Debug, Deserialize)]
pub struct SeedSampleRequest {
    #[serde(alias = "business_profile", alias = "profile")]
    pub sample: String,
    #[serde(default, alias = "tenant_id")]
    pub slug: Option<String>,
    #[serde(default)]
    pub legal_name: Option<String>,
    #[serde(default)]
    pub reuse_existing: bool,
    pub utc_offset_minutes: Option<i16>,
}

/// Static metadata for a built-in sample workspace profile.
#[derive(Debug, Clone, Copy)]
pub struct SampleWorkspaceSpec {
    pub sample_key: &'static str,
    pub profile: BusinessProfile,
    pub default_slug: &'static str,
    pub default_legal_name: &'static str,
    pub company_code: &'static str,
    pub street: &'static str,
    pub city: &'static str,
    pub state: &'static str,
    pub postal_code: &'static str,
    pub country_iso2: &'static str,
}

/// Resolves a sample key into its workspace specification.
pub fn resolve_sample_spec(raw: &str) -> SampleResult<SampleWorkspaceSpec> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hardware_d2c" => Ok(SampleWorkspaceSpec {
            sample_key: "hardware_d2c",
            profile: BusinessProfile::HardwareD2c,
            default_slug: "sunpulse-telemetry",
            default_legal_name: "Sunpulse Telemetry LLC",
            company_code: "SP01",
            street: "412 Industrial Pkwy Suite B",
            city: "Austin",
            state: "TX",
            postal_code: "78745",
            country_iso2: "US",
        }),
        "ag_farm" => Ok(SampleWorkspaceSpec {
            sample_key: "ag_farm",
            profile: BusinessProfile::AgFarm,
            default_slug: "cedar-ridge-orchard",
            default_legal_name: "Cedar Ridge Orchard & Cider Mill LLC",
            company_code: "CRO1",
            street: "1840 Peninsula Orchard Rd",
            city: "Traverse City",
            state: "MI",
            postal_code: "49686",
            country_iso2: "US",
        }),
        "cnc_job_shop" => Ok(SampleWorkspaceSpec {
            sample_key: "cnc_job_shop",
            profile: BusinessProfile::CncJobShop,
            default_slug: "redstone-precision",
            default_legal_name: "Redstone Precision CNC LLC",
            company_code: "RP01",
            street: "2210 Pewaukee Machine Way",
            city: "Waukesha",
            state: "WI",
            postal_code: "53188",
            country_iso2: "US",
        }),
        "smb_general" => Ok(SampleWorkspaceSpec {
            sample_key: "smb_general",
            profile: BusinessProfile::SmbGeneral,
            default_slug: "willow-spoke",
            default_legal_name: "Willow Spoke Bikes",
            company_code: "US01",
            street: "128 Willow Avenue",
            city: "Cedarville",
            state: "IA",
            postal_code: "50613",
            country_iso2: "US",
        }),
        "local_service" => Ok(SampleWorkspaceSpec {
            sample_key: "local_service",
            profile: BusinessProfile::LocalService,
            default_slug: "sparkline-exterior",
            default_legal_name: "Sparkline Exterior Services LLC",
            company_code: "SE01",
            street: "640 Meadowbrook Yard Dr",
            city: "Madison",
            state: "WI",
            postal_code: "53711",
            country_iso2: "US",
        }),
        "enterprise_mfg" => Ok(SampleWorkspaceSpec {
            sample_key: "enterprise_mfg",
            profile: BusinessProfile::EnterpriseMfg,
            default_slug: "midwest-hydraulics",
            default_legal_name: "Midwest Hydraulic Controls Corp.",
            company_code: "MH01",
            street: "900 Harbor Industrial Blvd",
            city: "Milwaukee",
            state: "WI",
            postal_code: "53204",
            country_iso2: "US",
        }),
        other => Err(SampleError::Validation(format!(
            "unsupported sample workspace '{other}'; expected one of: hardware_d2c, ag_farm, cnc_job_shop, smb_general, local_service, enterprise_mfg"
        ))),
    }
}

/// Seeds a newly created tenant database with the company record, profile COA, domain events,
/// books balances, operational records, and sample 3D CAD meshes for `spec`.
#[allow(clippy::too_many_arguments)]
pub fn seed_sample_workspace_db(
    spec: SampleWorkspaceSpec,
    tenant_slug: &str,
    tenant_dir: &Path,
    db: &Arc<TenantDb>,
    legal_name: &str,
    owner_user_id: &str,
    owner_display_name: &str,
    today: Option<NaiveDate>,
) -> SampleResult<Value> {
    let company_code = CompanyCode::new(spec.company_code);
    let company_record = CompanyRecord {
        company_code: company_code.clone(),
        legal_name: legal_name.to_string(),
        business_profile: spec.profile,
        base_currency: Currency::USD,
        fiscal_year_start_month: 1,
        tax_id: String::new(),
        street: spec.street.to_string(),
        city: spec.city.to_string(),
        state: spec.state.to_string(),
        postal_code: spec.postal_code.to_string(),
        country_iso2: spec.country_iso2.to_string(),
        phone: None,
        email: None,
        website: None,
        remit_to_note: None,
        logo_base64: None,
        show_barcode: false,
        multi_entity_group_id: None,
    };

    let (stored_company, seeded_accounts) = db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let accounts = MasterStore::seed_coa_for_profile(tx, company_code.as_str(), spec.profile)?;
        let company = MasterStore::create(tx, &company_record)?;
        Ok((company, accounts))
    })?;

    let company_ev = EventEnvelope::new(
        company_code.clone(),
        None,
        owner_user_id.to_string(),
        SAMPLE_SEEDER_WRITER,
        "company",
        company_code.as_str(),
        "company.created",
        json!({
            "tenant_slug": tenant_slug,
            "company_code": company_code.as_str(),
            "legal_name": legal_name,
            "functional_currency": "USD",
            "business_profile": spec.profile.as_str(),
            "sample_workspace": spec.sample_key,
        }),
    );
    let _ = db.append(&[company_ev])?;

    let actor = Actor {
        id: owner_user_id.to_string(),
        display_name: owner_display_name.to_string(),
        roles: vec![Role::Admin],
        allowed_companies: vec![company_code.clone()],
        allowed_plants: Vec::new(),
    };
    let as_of = today.unwrap_or_else(|| bomcad_erp_core::calendar::business_date(Utc::now(), None));

    let (seeded_summary, files) = match spec.sample_key {
        "hardware_d2c" => hardware_d2c::seed_hardware_d2c_workspace(
            tenant_dir,
            tenant_slug,
            db,
            &company_code,
            &actor,
            as_of,
        )?,
        "ag_farm" => {
            ag_farm::seed_ag_farm_workspace(tenant_dir, db, &company_code, &actor, as_of)?
        }
        "cnc_job_shop" => cnc_job_shop::seed_cnc_job_shop_workspace(
            tenant_dir,
            tenant_slug,
            db,
            &company_code,
            &actor,
            as_of,
        )?,
        "smb_general" => bike_shop::seed(db, &company_code, &actor, as_of)?,
        "local_service" => local_service::seed_local_service_workspace(
            tenant_dir,
            db,
            &company_code,
            &actor,
            as_of,
        )?,
        "enterprise_mfg" => enterprise_mfg::seed_enterprise_mfg_workspace(
            tenant_dir,
            tenant_slug,
            db,
            &company_code,
            &actor,
            as_of,
        )?,
        _ => unreachable!("resolve_sample_spec restricts sample_key"),
    };

    let mut health = db.health_stats()?;
    health.db_path = None;

    Ok(json!({
        "slug": tenant_slug,
        "sample": spec.sample_key,
        "business_profile": spec.profile.as_str(),
        "company_code": company_code.as_str(),
        "company": stored_company,
        "coa_accounts_seeded": seeded_accounts.len(),
        "reused": false,
        "seeded": seeded_summary,
        "files": files,
        "health": health,
    }))
}

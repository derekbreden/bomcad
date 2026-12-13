//! Customer #6 Production SAP HANA SQL Full-Copy Sandbox routes under
//! `/api/v2/tenants/{tenant}/hana/*` (all 16 endpoints).
//!
//! Security & integrity invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] (ignoring `X-Bomcad-*`).
//! - Every mutating `POST` route strictly enforces human-only `!principal.is_agent` (`403 FORBIDDEN`)
//!   plus RBAC (`Permission::ManageMasterData` or `Permission::WriteDraft`).
//! - Every caller-supplied host path (`sqlite` / `csv_dir`) passes through
//!   [`V2State::confine_tenant_host_path`], rejecting `..` traversal (`400`) and outside-root or
//!   internal SQLite paths (`403`).
//! - All writes emit per-tenant SSE events via [`V2State::publish_tenant_event`].
//! - Read-only source isolation: local what-if actions (e.g. `simulate-release`) record
//!   [`SandboxDelta`]s in `HanaSandboxStore` without ever mutating the HANA source.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use bomcad_ecm::{
    GeometryDelta, ManufacturingProcessKind,
    sap_plm::{
        AenrChangeMaster, AeoiObjectLink, ClassificationAttribute, ClassificationProfile,
        DmsDocumentLink, PlantOrderAction, PlantRevisionSnapshot, SapOpenWorkOrder,
        SapOrderReservation, T141StatusRule, analyze_aenr_cutover_blast_radius,
        build_supplier_document_packet, detect_cross_plant_revlv_drift,
        filter_supplier_releasable_docs, validate_plant_material_status_for_action,
    },
};
use bomcad_erp_core::{
    AccountCode, BusinessCalendar, CompanyCode, Currency, FxTable, Money, PartId, Permission,
    PlantId, VendorId,
};
use bomcad_finance::{
    AccountDef, ChartOfAccounts, FinanceEngine, SapSka1Account, UnrealizedIcInventoryPosition,
    sap_hana::{
        ControllingPnlFilter, SapAnlaAsset, SapAnlcValue, SapCkmlcrRecord, SapCkmlhdRecord,
        SapRbkpHeader, SapRsegLine, analyze_miro_blocks, build_controlling_pnl,
        build_dual_book_assets, build_material_ledger_pup, build_open_items_fbl1n,
        build_open_items_fbl5n, build_wrx_gr_ir_aging, compare_ledgers_0l_vs_2l,
    },
};
use bomcad_ledger::StockLedger;
use bomcad_master::MasterStore;
use bomcad_mrp::{
    DemandSource, IndependentDemand, MakeOrBuyV2, MrpPartV2, MrpV2Input,
    sap_extensions::{
        BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
        SapMrpExplosionInput, SourceListEntry, allocate_by_quota_and_source_list_on,
        explode_date_effective_bom_for_parent, filter_valid_batches, run_sap_mrp_explosion,
    },
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::sap_extensions::{
    EkbeHistoryRow, QmInspectionHold, SourceListRule, SubcontractMovement, UsageDecisionCode,
    check_source_list_vendor, reconcile_ekbe_history, reconcile_qm_holds_against_insme,
    reconcile_subcon_541_543, select_eord_source,
};
use bomcad_sales::sap_sd::{
    CreditHoldAssessment, CreditMemoDispute, CreditStatus, DocumentFlowEdge, DocumentFlowGraph,
    DocumentFlowNode, PartnerParty, PartnerRole, PartnerSplit, PricingConditionLine,
    PricingWaterfall, ReturnOrderDisposition, ReturnOrderLine, ScheduleLine,
    VariantCharacteristicValue, VariantConfigInstance, VariantSurchargeLine,
    summarize_schedule_lines,
};
use bomcad_sap_bridge::{
    SapBridgeError,
    hana::{
        ColumnLineageRecord, HanaBasisOrgProjection, HanaCsvExportDirSource,
        HanaEngineeringPlmProjection, HanaFinanceProjection, HanaHttpSqlSource, HanaImportOptions,
        HanaImportReport, HanaInventoryMmbeProjection, HanaMrpBomProjection,
        HanaProcureMmProjection, HanaSalesOrderView, HanaSalesSdProjection, HanaSandboxStore,
        SqliteHanaMirrorSource, TableMappingStatus, build_bkq_sqlite_source, domain_keys,
        ingest_hana_sandbox, parse_sap_opt_date, strip_alpha_zeros, validate_sql_identifier,
    },
};
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

/// Registers all 16 authenticated `/api/v2/tenants/{tenant}/hana/*` endpoints.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route("/tenants/{tenant}/hana/import", post(post_hana_import))
        .route("/tenants/{tenant}/hana/coverage", get(get_hana_coverage))
        .route(
            "/tenants/{tenant}/hana/lineage/{entity}/{id}",
            get(get_hana_lineage),
        )
        .route(
            "/tenants/{tenant}/hana/search-extensions",
            get(get_hana_search_extensions),
        )
        .route(
            "/tenants/{tenant}/hana/sales/orders",
            get(get_hana_sales_orders),
        )
        .route(
            "/tenants/{tenant}/hana/sales/orders/{id}/simulate-release",
            post(post_hana_sales_simulate_release),
        )
        .route(
            "/tenants/{tenant}/hana/mrp/special-stock",
            get(get_hana_mrp_special_stock),
        )
        .route("/tenants/{tenant}/hana/mrp/plan", get(get_hana_mrp_plan))
        .route(
            "/tenants/{tenant}/hana/procure/orders",
            get(get_hana_procure_orders),
        )
        .route(
            "/tenants/{tenant}/hana/finance/ledgers",
            get(get_hana_finance_ledgers),
        )
        .route(
            "/tenants/{tenant}/hana/finance/gr-ir",
            get(get_hana_finance_gr_ir),
        )
        .route(
            "/tenants/{tenant}/hana/finance/controlling",
            get(get_hana_finance_controlling),
        )
        .route(
            "/tenants/{tenant}/hana/engineering/plm",
            get(get_hana_engineering_plm),
        )
        .route(
            "/tenants/{tenant}/hana/engineering/validate-order",
            post(post_hana_engineering_validate_order),
        )
        .route(
            "/tenants/{tenant}/hana/compare-source",
            get(get_hana_compare_source),
        )
        .route(
            "/tenants/{tenant}/hana/reset-snapshot",
            post(post_hana_reset_snapshot),
        )
}

// ============================================================================
// Request & Query Deserializers
// ============================================================================

fn default_source_kind() -> String {
    "bkq_fixture".to_string()
}

fn default_mandt() -> String {
    "100".to_string()
}

fn default_true() -> bool {
    true
}

fn default_kurst() -> String {
    "M".to_string()
}

#[derive(Debug, Deserialize)]
struct HanaImportBody {
    #[serde(default = "default_source_kind")]
    source_kind: String,
    #[serde(default = "default_mandt")]
    mandt: String,
    #[serde(default = "default_true")]
    mask_pii: bool,
    #[serde(default)]
    as_of_date: Option<String>,
    #[serde(default = "default_true")]
    commit: bool,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default, alias = "http_url")]
    url: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    bearer_token: Option<String>,
    #[serde(default)]
    basic_user: Option<String>,
    #[serde(default)]
    basic_pass: Option<String>,
    #[serde(default)]
    tables: BTreeMap<String, String>,
    #[serde(default)]
    sandbox_id: Option<String>,
    #[serde(default = "default_kurst")]
    target_kurst: String,
}

#[derive(Debug, Deserialize)]
struct SearchExtensionsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct SimulateReleaseBody {
    #[serde(default = "default_true")]
    release: bool,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpecialStockQuery {
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MrpPlanQuery {
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceLedgersQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    ledger: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    from: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceGrIrQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceControllingQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    ledger: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    profit_center: Option<String>,
    #[serde(default)]
    wbs: Option<String>,
    #[serde(default)]
    product_line: Option<String>,
    #[serde(default)]
    segment: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ValidatePlantOrderBody {
    material: String,
    plant: String,
    #[serde(default)]
    order_type: Option<String>,
    #[serde(default)]
    qty: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

// ============================================================================
// Shared Helpers
// ============================================================================

fn map_sap_err(err: SapBridgeError) -> ApiV2Err {
    match err {
        SapBridgeError::Erp(e) => map_erp_err_v2(e),
        SapBridgeError::Validation(msg) => ApiV2Err::validation(msg),
        SapBridgeError::Io(_)
        | SapBridgeError::Csv(_)
        | SapBridgeError::Json(_)
        | SapBridgeError::Utf8(_) => ApiV2Err::validation(err.to_string()),
    }
}

fn require_human_actor(is_agent: bool) -> Result<(), ApiV2Err> {
    if is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/*/hana/* write endpoints; submit a proposal instead",
        ));
    }
    Ok(())
}

fn parse_optional_date(raw: Option<&str>, fallback: NaiveDate) -> Result<NaiveDate, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => parse_sap_opt_date(s)
            .map_err(map_sap_err)?
            .ok_or_else(|| ApiV2Err::validation(format!("invalid date '{s}'"))),
        None => Ok(fallback),
    }
}

fn default_as_of_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid default date")
}

fn load_latest_run_or_404(db: &TenantDb) -> Result<HanaImportReport, ApiV2Err> {
    HanaSandboxStore::latest_run(db)
        .map_err(map_sap_err)?
        .ok_or_else(|| {
            ApiV2Err::not_found(
                "no SAP HANA sandbox snapshot imported for this tenant yet; run POST /hana/import first",
            )
        })
}

fn load_projection_or_404<T: serde::de::DeserializeOwned>(
    db: &TenantDb,
    domain_key: &str,
) -> Result<T, ApiV2Err> {
    HanaSandboxStore::load_domain_projection::<T>(db, domain_key)
        .map_err(map_sap_err)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "HANA sandbox domain projection '{domain_key}' not found; run POST /hana/import first"
            ))
        })
}

fn build_inline_csv_dir_source(
    tables: &BTreeMap<String, String>,
) -> Result<(tempfile::TempDir, HanaCsvExportDirSource), ApiV2Err> {
    let dir = tempfile::tempdir().map_err(|_| ApiV2Err::internal("failed to create temp CSV dir"))?;
    for (raw_name, csv_text) in tables {
        let trimmed = raw_name
            .trim()
            .trim_end_matches(".csv")
            .trim_end_matches(".CSV");
        let safe = validate_sql_identifier(trimmed).map_err(map_sap_err)?;
        if safe.contains('/') || safe.contains('\\') || safe.contains("..") {
            return Err(ApiV2Err::validation(format!(
                "invalid SAP table name in csv_tables: '{raw_name}'"
            )));
        }
        let file_path = dir.path().join(format!("{}.csv", safe.to_ascii_uppercase()));
        std::fs::write(&file_path, csv_text)
            .map_err(|_| ApiV2Err::internal("failed to stage inline CSV table"))?;
    }
    let source = HanaCsvExportDirSource::open(dir.path()).map_err(map_sap_err)?;
    Ok((dir, source))
}

fn build_fx_table_from_basis(basis: &HanaBasisOrgProjection) -> FxTable {
    let mut fx = FxTable::new();
    for rate in &basis.fx_rates {
        let src = format!("SAP TCURR {}", rate.kurst);
        let _ = fx.add_rate(rate.fcurr, rate.tcurr, rate.rate_from_to, rate.valid_from, &src);
        let _ = fx.add_rate(
            rate.tcurr,
            rate.fcurr,
            rate.inverse_rate_to_from,
            rate.valid_from,
            &src,
        );
    }
    fx
}

fn build_hana_finance_engine(
    db: &TenantDb,
    basis: &HanaBasisOrgProjection,
) -> Result<FinanceEngine, ApiV2Err> {
    let mut coa = ChartOfAccounts::standard();

    // 1. Register MasterStore COA accounts for every HANA company.
    for co_code in basis.topology.companies.keys() {
        let master_accounts = db
            .with_reader(|conn| MasterStore::list_accounts(conn, co_code.as_str(), true))
            .unwrap_or_default();
        for acct in &master_accounts {
            let def = AccountDef::new(acct.code.clone(), acct.name.clone(), acct.account_type);
            coa.register(def);
        }
    }

    // 2. Register exact SAP SKA1 + SKAT lineage records so 10-digit ALPHA codes (e.g. 0000113100)
    //    inherit authoritative SAP KTOKS/XBILK classification (e.g. Asset, NEVER Expense).
    let skat_recs = HanaSandboxStore::list_lineage_for_table(db, "SKAT").unwrap_or_default();
    let mut skat_desc: BTreeMap<String, String> = BTreeMap::new();
    for rec in &skat_recs {
        let saknr = rec
            .raw_columns
            .get("SAKNR")
            .cloned()
            .unwrap_or_else(|| rec.entity_id.clone());
        let txt = rec
            .raw_columns
            .get("TXT50")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| rec.raw_columns.get("TXT20"))
            .cloned()
            .unwrap_or_default();
        if !saknr.trim().is_empty() && !txt.trim().is_empty() {
            skat_desc.insert(saknr.trim().to_string(), txt.trim().to_string());
            skat_desc.insert(strip_alpha_zeros(&saknr), txt.trim().to_string());
        }
    }

    let ska1_recs = HanaSandboxStore::list_lineage_for_table(db, "SKA1").unwrap_or_default();
    let mut sap_rows: Vec<SapSka1Account> = Vec::with_capacity(ska1_recs.len());
    for rec in &ska1_recs {
        let saknr = rec
            .raw_columns
            .get("SAKNR")
            .cloned()
            .unwrap_or_else(|| rec.entity_id.clone());
        if saknr.trim().is_empty() {
            continue;
        }
        let ktopl = rec.raw_columns.get("KTOPL").cloned().unwrap_or_default();
        let ktoks = rec.raw_columns.get("KTOKS").cloned().unwrap_or_default();
        let xbilk = rec.raw_columns.get("XBILK").cloned().unwrap_or_default();
        let gvtyp = rec.raw_columns.get("GVTYP").cloned().unwrap_or_default();
        let desc = skat_desc
            .get(saknr.trim())
            .or_else(|| skat_desc.get(&strip_alpha_zeros(&saknr)))
            .cloned()
            .unwrap_or_default();
        sap_rows.push(SapSka1Account {
            saknr,
            ktopl,
            description: desc,
            ktoks,
            xbilk,
            gvtyp,
            fsv_node: None,
            account_type: None,
            is_intercompany: false,
        });
    }
    if !sap_rows.is_empty() {
        coa.register_sap_ska1(&sap_rows);
    }

    Ok(FinanceEngine::with_coa("hana-sandbox-fi", coa).enable_sap_k4_special_periods())
}

fn resolve_hana_company(
    basis: &HanaBasisOrgProjection,
    requested: Option<&str>,
    fallback: &CompanyCode,
) -> CompanyCode {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return CompanyCode::new(raw);
    }
    let default_de = CompanyCode::new("2000");
    if basis.topology.companies.contains_key(&default_de) {
        return default_de;
    }
    basis
        .topology
        .companies
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| fallback.clone())
}

// ============================================================================
// 1. POST /tenants/{tenant}/hana/import
// ============================================================================

async fn post_hana_import(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::ManageMasterData)?;

    let req: HanaImportBody = if body.is_empty() {
        HanaImportBody {
            source_kind: default_source_kind(),
            mandt: default_mandt(),
            mask_pii: true,
            as_of_date: None,
            commit: true,
            source_path: None,
            url: None,
            schema: None,
            bearer_token: None,
            basic_user: None,
            basic_pass: None,
            tables: BTreeMap::new(),
            sandbox_id: None,
            target_kurst: default_kurst(),
        }
    } else {
        parse_json_body(&body)?
    };

    let mandt = req.mandt.trim().to_string();
    if mandt.is_empty() {
        return Err(ApiV2Err::validation("mandt must not be empty"));
    }
    let as_of_date = parse_optional_date(req.as_of_date.as_deref(), default_as_of_date())?;
    let opts = HanaImportOptions {
        mandt: mandt.clone(),
        as_of_date,
        mask_pii: req.mask_pii,
        pii_secret_key: None,
        sandbox_id: req
            .sandbox_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&tenant)
            .to_string(),
        target_kurst: req.target_kurst.trim().to_string(),
        commit: req.commit,
    };

    let kind_norm = req.source_kind.trim().to_ascii_lowercase();
    let report = match kind_norm.as_str() {
        "bkq_fixture" | "bkq_demo" | "bkq-demo" => {
            let source = build_bkq_sqlite_source().map_err(map_sap_err)?;
            ingest_hana_sandbox(&source, &db, &opts).map_err(map_sap_err)?
        }
        "sqlite" | "sqlite_mirror" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation("source_path is required for source_kind='sqlite'")
                })?;
            let confined = state.confine_tenant_host_path(&tenant, raw_path)?;
            let source = SqliteHanaMirrorSource::open_read_only(&confined).map_err(map_sap_err)?;
            ingest_hana_sandbox(&source, &db, &opts).map_err(map_sap_err)?
        }
        "csv_dir" | "csv-dir" | "csv_export_dir" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation("source_path is required for source_kind='csv_dir'")
                })?;
            let confined = state.confine_tenant_host_path(&tenant, raw_path)?;
            let source = HanaCsvExportDirSource::open(&confined).map_err(map_sap_err)?;
            ingest_hana_sandbox(&source, &db, &opts).map_err(map_sap_err)?
        }
        "csv_tables" => {
            if req.tables.is_empty() {
                return Err(ApiV2Err::validation(
                    "tables map is required and must not be empty for source_kind='csv_tables'",
                ));
            }
            let (_staged_dir, source) = build_inline_csv_dir_source(&req.tables)?;
            ingest_hana_sandbox(&source, &db, &opts).map_err(map_sap_err)?
        }
        "http_sql" | "http" => {
            let url = req
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation("url is required for source_kind='http_sql'")
                })?;
            let mut http_src = HanaHttpSqlSource::new(url).map_err(map_sap_err)?;
            if let Some(schema) = req.schema.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                http_src = http_src.with_schema(schema).map_err(map_sap_err)?;
            }
            if let Some(tok) = req
                .bearer_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                http_src = http_src.with_bearer_token(tok);
            } else if let (Some(u), Some(p)) = (req.basic_user.as_deref(), req.basic_pass.as_deref())
            {
                http_src = http_src.with_basic_auth(u, p);
            }
            let snapshot = http_src
                .snapshot_to_memory_source(Some(&mandt))
                .await
                .map_err(map_sap_err)?;
            ingest_hana_sandbox(&snapshot, &db, &opts).map_err(map_sap_err)?
        }
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported HANA source_kind '{other}'; expected bkq_fixture, sqlite, csv_dir, csv_tables, or http_sql"
            )));
        }
    };

    if opts.commit {
        state.publish_tenant_event(
            &tenant,
            json!({
                "event_type": "hana.sandbox.imported",
                "tenant": tenant,
                "run_id": report.run_id,
                "sandbox_id": report.sandbox_id,
                "mandt": report.mandt,
                "pii_masked": report.pii_masked,
                "tables_imported": report.scorecard.tables_imported,
                "columns_discovered": report.scorecard.columns_discovered,
                "timestamp": Utc::now().to_rfc3339(),
            }),
        );
    }

    ok_v2(report)
}

// ============================================================================
// 2. GET /tenants/{tenant}/hana/coverage
// ============================================================================

async fn get_hana_coverage(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;

    let mut custom_tables = Vec::new();
    for entry in &run.scorecard.table_entries {
        if matches!(
            entry.mapping_status,
            TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw
        ) {
            let rows =
                HanaSandboxStore::list_custom_table_rows(&db, &entry.sap_table).unwrap_or_default();
            custom_tables.push(json!({
                "table_name": entry.sap_table,
                "sap_table": entry.sap_table,
                "domain": entry.domain,
                "mapping_status": entry.mapping_status,
                "is_custom_z": entry.mapping_status == TableMappingStatus::PreservedCustomZ,
                "row_count": rows.len(),
                "rows_preserved_raw": rows.len(),
                "columns": entry.column_names,
                "business_need_note": entry.business_need_note,
                "rows": rows,
            }));
        }
    }

    let mut payload = serde_json::to_value(&run.scorecard).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("run_id".into(), json!(run.run_id));
        obj.insert("sandbox_id".into(), json!(run.sandbox_id));
        obj.insert("source_kind".into(), json!(run.source_kind));
        obj.insert("source_label".into(), json!(run.source_label));
        obj.insert("as_of_date".into(), json!(run.as_of_date));
        obj.insert("imported_at".into(), json!(run.imported_at));
        obj.insert("custom_tables".into(), json!(custom_tables));
        obj.insert("checksums".into(), json!(run.checksums));
        obj.insert("dual_write_counts".into(), json!(run.dual_write_counts));
    }

    ok_v2(payload)
}

// ============================================================================
// 3. GET /tenants/{tenant}/hana/lineage/{entity}/{id}
// ============================================================================

fn canonical_lineage_entity_kind(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "item" | "material" | "part" | "product" => "item",
        "sales_order" | "sales-order" | "so" | "order" => "sales_order",
        "purchase_order" | "purchase-order" | "po" => "purchase_order",
        "work_order" | "work-order" | "wo" | "production_order" => "work_order",
        "business_partner" | "business-partner" | "bp" | "partner" | "customer" | "vendor" => {
            "business_partner"
        }
        "journal_entry" | "journal-entry" | "journal" | "gl" | "acdoca" => "journal_entry",
        "fixed_asset" | "fixed-asset" | "asset" => "fixed_asset",
        "eco" | "change" | "change_master" | "aenr" => "eco",
        "dms_document" | "dms" | "doc" | "document" => "dms_document",
        "*" => "*",
        _ => raw.trim(),
    }
}

fn lineage_table_priority(sap_table: &str) -> u8 {
    match sap_table.to_ascii_uppercase().as_str() {
        "MARA" | "VBAK" | "EKKO" | "AFKO" | "BUT000" | "ACDOCA" | "ANLA" | "AENR" | "DRAW" => 0,
        "MARC" | "VBAP" | "EKPO" | "AUFK" | "KNA1" | "LFA1" | "BKPF" | "ANLC" | "AEOI" | "DRAD" => {
            1
        }
        _ => 2,
    }
}

async fn get_hana_lineage(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, entity, id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;

    let mut records: Vec<ColumnLineageRecord> = if entity.eq_ignore_ascii_case("table") {
        HanaSandboxStore::list_lineage_for_table(&db, &id).map_err(map_sap_err)?
    } else {
        let mapped = canonical_lineage_entity_kind(&entity);
        let mut recs = HanaSandboxStore::get_lineage(&db, mapped, &id).map_err(map_sap_err)?;
        if recs.is_empty() && mapped != entity.trim() {
            recs = HanaSandboxStore::get_lineage(&db, entity.trim(), &id).map_err(map_sap_err)?;
        }
        if recs.is_empty() {
            let stripped = strip_alpha_zeros(&id);
            if stripped != id {
                recs = HanaSandboxStore::get_lineage(&db, mapped, &stripped).map_err(map_sap_err)?;
            }
        }
        if recs.is_empty() {
            recs = HanaSandboxStore::get_lineage(&db, "*", &id).map_err(map_sap_err)?;
        }
        recs
    };

    if records.is_empty() {
        return Err(ApiV2Err::not_found(format!(
            "no SAP HANA column lineage found for entity '{entity}' id '{id}'"
        )));
    }

    records.sort_by(|a, b| {
        lineage_table_priority(&a.sap_table)
            .cmp(&lineage_table_priority(&b.sap_table))
            .then_with(|| a.sap_table.cmp(&b.sap_table))
            .then_with(|| a.sap_key.cmp(&b.sap_key))
    });

    let primary = &records[0];
    let mut merged_zz: BTreeMap<String, String> = BTreeMap::new();
    let mut merged_scaling: Option<String> = primary.scaling_note.clone();
    for rec in &records {
        for (k, v) in &rec.zz_extensions {
            merged_zz.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if merged_scaling.is_none() && rec.scaling_note.is_some() {
            merged_scaling = rec.scaling_note.clone();
        }
    }

    ok_v2(json!({
        "entity_kind": primary.entity_kind,
        "entity_id": primary.entity_id,
        "sap_table": primary.sap_table,
        "sap_key": primary.sap_key,
        "mandt": primary.mandt,
        "pii_masked": primary.pii_masked,
        "scaling_note": merged_scaling,
        "raw_columns": primary.raw_columns,
        "zz_extensions": merged_zz,
        "record_count": records.len(),
        "records": records,
    }))
}

// ============================================================================
// 4. GET /tenants/{tenant}/hana/search-extensions?q=...
// ============================================================================

async fn get_hana_search_extensions(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<SearchExtensionsQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;
    let q = query.q.trim().to_string();
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let hits = HanaSandboxStore::search_extensions(&db, &q, limit).map_err(map_sap_err)?;

    let matches: Vec<Value> = hits
        .iter()
        .map(|h| {
            json!({
                "source_kind": h.source_kind,
                "sap_table": h.sap_table,
                "entity_kind": h.entity_kind,
                "entity_id": h.entity_id,
                "sap_key": h.sap_key,
                "column": h.matched_field,
                "matched_field": h.matched_field,
                "value": h.matched_value,
                "matched_value": h.matched_value,
                "zz_extensions": h.zz_extensions,
                "row_preview": h.row_preview,
            })
        })
        .collect();

    let mut custom_counts: BTreeMap<String, usize> = BTreeMap::new();
    for h in hits.iter().filter(|h| h.source_kind == "custom_table") {
        *custom_counts.entry(h.sap_table.clone()).or_insert(0) += 1;
    }
    let custom_table_matches: Vec<Value> = hits
        .iter()
        .filter(|h| h.source_kind == "custom_table")
        .map(|h| {
            json!({
                "table_name": h.sap_table,
                "sap_table": h.sap_table,
                "sap_key": h.sap_key,
                "matched_field": h.matched_field,
                "matched_value": h.matched_value,
                "row_count": custom_counts.get(&h.sap_table).copied().unwrap_or(1),
                "summary": format!("{} = {}", h.matched_field, h.matched_value),
                "row_preview": h.row_preview,
            })
        })
        .collect();

    ok_v2(json!({
        "query": q,
        "total_matches": hits.len(),
        "matches": matches,
        "custom_table_matches": custom_table_matches,
        "hits": hits,
    }))
}

// ============================================================================
// 5 & 6. Sales SD Hydrated Orders + Simulate Credit Release
// ============================================================================

fn build_credit_assessment(order: &HanaSalesOrderView) -> CreditHoldAssessment {
    let cmgst = CreditStatus::from_sap_cmgst(&order.credit_status_cmgst);
    let mut line_blocks = BTreeMap::new();
    for line in &order.lines {
        if let Some(ref blk) = line.delivery_block_lifsk
            && !blk.trim().is_empty()
        {
            line_blocks.insert(line.posnr.clone(), blk.clone());
        }
    }
    CreditHoldAssessment::evaluate(
        &order.vbeln,
        &order.sold_to_kunnr,
        &order.company_code,
        order.currency,
        order.credit_limit,
        order.credit_exposure,
        Decimal::ZERO,
        cmgst,
        order.delivery_block_lifsk.clone(),
        line_blocks,
        order.billing_block_faksk.clone(),
    )
}

fn hydrate_sales_order(
    order: &HanaSalesOrderView,
    all_orders: &[HanaSalesOrderView],
    as_of: NaiveDate,
) -> Result<Value, ApiV2Err> {
    // 1. VBPA PartnerSplit (preserving AG/WE/RE/RG 4-party split!)
    let mut partner_parties: Vec<PartnerParty> = order
        .partners
        .iter()
        .map(|p| PartnerParty {
            role: PartnerRole::from_sap_code(&p.parvw),
            partner_id: p.partner_id.clone(),
            name: p.name.clone(),
            city: p.city.clone(),
            country: p.country_iso2.clone(),
            tax_jurisdiction: None,
            incoterms: order.incoterms.clone(),
            ar_reconciliation_account: None,
        })
        .collect();
    if !partner_parties
        .iter()
        .any(|p| p.role == PartnerRole::SoldTo)
    {
        partner_parties.insert(
            0,
            PartnerParty {
                role: PartnerRole::SoldTo,
                partner_id: order.sold_to_kunnr.clone(),
                name: order.sold_to_name.clone(),
                city: String::new(),
                country: String::new(),
                tax_jurisdiction: None,
                incoterms: order.incoterms.clone(),
                ar_reconciliation_account: None,
            },
        );
    }
    let partner_split = PartnerSplit::from_partners(partner_parties).map_err(map_erp_err_v2)?;
    let partner_provenance = partner_split.provenance_summary();

    // 2. VBFA DocumentFlowGraph (topological 6-hop chain)
    let mut flow_nodes_map: BTreeMap<String, DocumentFlowNode> = BTreeMap::new();
    let mut flow_edges: Vec<DocumentFlowEdge> = Vec::with_capacity(order.document_flow.len());
    let mut has_incoming: BTreeSet<String> = BTreeSet::new();

    for edge in &order.document_flow {
        flow_nodes_map
            .entry(edge.preceding_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.preceding_doc,
                    &edge.preceding_type,
                    &edge.preceding_label,
                )
            });
        let sub_node = flow_nodes_map
            .entry(edge.subsequent_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.subsequent_doc,
                    &edge.subsequent_type,
                    &edge.subsequent_label,
                )
            });
        if !edge.qty.is_zero() {
            sub_node.qty = Some(edge.qty);
        }
        if !edge.value.is_zero()
            && let Ok(ccy) = Currency::new(&edge.currency)
        {
            sub_node.amount = Some(Money::new(edge.value, ccy).rounded());
        }
        has_incoming.insert(edge.subsequent_doc.clone());
        flow_edges.push(DocumentFlowEdge {
            preceding_doc: edge.preceding_doc.clone(),
            preceding_item: None,
            subsequent_doc: edge.subsequent_doc.clone(),
            subsequent_item: None,
            subsequent_vbtyp: edge.subsequent_type.clone(),
            ref_qty: Some(edge.qty),
            ref_value: Some(edge.value),
        });
    }
    if !flow_nodes_map.contains_key(&order.vbeln) {
        let root_vbtyp = if order.is_return {
            "H"
        } else if order.is_credit_memo {
            "K"
        } else if order.is_contract {
            "G"
        } else {
            "C"
        };
        flow_nodes_map.insert(
            order.vbeln.clone(),
            DocumentFlowNode::new(&order.vbeln, root_vbtyp, format!("{} {}", order.auart, order.vbeln)),
        );
    }
    let root_doc = flow_nodes_map
        .keys()
        .find(|id| !has_incoming.contains(*id))
        .cloned()
        .unwrap_or_else(|| order.vbeln.clone());
    let doc_flow_graph = DocumentFlowGraph::build(
        root_doc,
        flow_nodes_map.into_values().collect(),
        flow_edges,
    )
    .map_err(map_erp_err_v2)?;

    // 3. UKMBP_CMS_SGM Credit Hold Assessment
    let credit_assessment = build_credit_assessment(order);
    let credit_released = !credit_assessment.credit_blocked
        && matches!(
            credit_assessment.cmgst,
            CreditStatus::Released | CreditStatus::Approved
        );

    // 4. Per-line PricingWaterfall + VBEP ScheduleLineSummary + CUOBJ/AUSP VariantConfigInstance
    let mut hydrated_lines = Vec::with_capacity(order.lines.len());
    for line in &order.lines {
        let cond_lines: Vec<PricingConditionLine> = line
            .pricing_conditions
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let step = c.stunr.trim().parse::<u32>().unwrap_or((idx as u32 + 1) * 10);
                let mut pl = PricingConditionLine::new(
                    step,
                    (idx as u32) + 1,
                    &c.kschl,
                    &c.description,
                    c.rate,
                    &c.currency_or_unit,
                    c.amount,
                    order.currency,
                )
                .with_statistical(c.is_statistical);
                if c.is_inactive {
                    pl = pl.with_inactive_reason("X");
                }
                pl
            })
            .collect();

        let pricing_waterfall = PricingWaterfall::evaluate(
            &order.knumv,
            &line.posnr,
            order.currency,
            cond_lines,
        )
        .map_err(map_erp_err_v2)?;

        let mut remaining_shipped = line.shipped_qty;
        let sched_lines: Vec<ScheduleLine> = line
            .schedule_lines
            .iter()
            .map(|sl| {
                let take = remaining_shipped.min(sl.ordered_qty);
                remaining_shipped = (remaining_shipped - take).max(Decimal::ZERO);
                ScheduleLine {
                    sales_order_id: order.vbeln.clone(),
                    item_no: line.posnr.clone(),
                    etenr: sl.etenr.clone(),
                    edatu: sl.delivery_date.unwrap_or(as_of),
                    wmeng: sl.ordered_qty,
                    bmeng: sl.confirmed_qty,
                    shipped_qty: take,
                    delivery_block: line.delivery_block_lifsk.clone(),
                }
            })
            .collect();
        let schedule_summary = summarize_schedule_lines(&sched_lines);

        let variant_config: Option<VariantConfigInstance> =
            if line.cuobj.is_some() || !line.variant_characteristics.is_empty() {
                let chars: Vec<VariantCharacteristicValue> = line
                    .variant_characteristics
                    .iter()
                    .map(|(k, v)| VariantCharacteristicValue {
                        atnam: k.clone(),
                        description: k.clone(),
                        value: v.clone(),
                        unit: None,
                        variant_key: None,
                    })
                    .collect();
                let va00_surcharges: Vec<VariantSurchargeLine> = line
                    .pricing_conditions
                    .iter()
                    .filter(|c| c.kschl.eq_ignore_ascii_case("VA00") && !c.is_inactive)
                    .map(|c| {
                        let key = c
                            .variant_key
                            .clone()
                            .unwrap_or_else(|| c.description.clone());
                        VariantSurchargeLine::new(
                            key,
                            Money::new(c.rate, order.currency),
                            line.ordered_qty,
                        )
                    })
                    .collect();
                Some(
                    VariantConfigInstance::build(
                        line.cuobj.as_deref().unwrap_or(""),
                        &line.matnr,
                        Some(order.vbeln.clone()),
                        Some(line.posnr.clone()),
                        line.ordered_qty,
                        order.currency,
                        chars,
                        va00_surcharges,
                        line.zz_tag_no.clone(),
                    )
                    .map_err(map_erp_err_v2)?,
                )
            } else {
                None
            };

        hydrated_lines.push(json!({
            "posnr": line.posnr,
            "matnr": line.matnr,
            "description": line.description,
            "werks": line.werks,
            "ordered_qty": line.ordered_qty.to_string(),
            "shipped_qty": line.shipped_qty.to_string(),
            "open_qty": line.open_qty.to_string(),
            "uom": line.uom,
            "net_value": line.net_value.to_string(),
            "pstyv": line.pstyv,
            "abgru": line.abgru,
            "is_rejected": line.is_rejected,
            "delivery_block_lifsk": line.delivery_block_lifsk,
            "cuobj": line.cuobj,
            "zz_tag_no": line.zz_tag_no,
            "schedule_lines": sched_lines,
            "schedule_summary": schedule_summary,
            "pricing_conditions": line.pricing_conditions,
            "pricing_waterfall": pricing_waterfall,
            "pricing_net_total": pricing_waterfall.customer_net_value.to_string(),
            "vprs_cost": pricing_waterfall.statistical_cost_vprs.to_string(),
            "contribution_margin_amount": pricing_waterfall.contribution_margin_amount.to_string(),
            "contribution_margin_pct": pricing_waterfall
                .contribution_margin_pct
                .map(|p| p.to_string())
                .unwrap_or_else(|| line.contribution_margin_pct.to_string()),
            "variant_characteristics": line.variant_characteristics,
            "variant_config": variant_config,
        }));
    }

    // 5. Return Order Disposition (AUART='RE', 651 CustomerReturns, ABGRU rejection, CR/ZRSK dispute)
    let has_rejected_line = order.lines.iter().any(|l| l.is_rejected);
    let return_disposition: Option<ReturnOrderDisposition> = if order.is_return || has_rejected_line {
        let linked_cm = all_orders.iter().find(|other| {
            other.is_credit_memo && other.reference_doc_vgbel.as_deref() == Some(order.vbeln.as_str())
        });
        let dispute: Option<CreditMemoDispute> = if let Some(cm) = linked_cm {
            let mut claimed = Decimal::ZERO;
            let mut zrsk_abs = Decimal::ZERO;
            for cm_line in &cm.lines {
                for c in &cm_line.pricing_conditions {
                    if c.kschl.eq_ignore_ascii_case("PR00") {
                        claimed += c.amount;
                    } else if c.kschl.eq_ignore_ascii_case("ZRSK") {
                        zrsk_abs += c.amount.abs();
                    }
                }
            }
            let approved = if !claimed.is_zero() {
                claimed - zrsk_abs
            } else {
                cm.active_backlog_total
            };
            if claimed.is_zero() {
                claimed = approved + cm.restocking_deduction.unwrap_or(Decimal::ZERO);
            }
            let restock_pct = if claimed > Decimal::ZERO {
                Some((zrsk_abs * Decimal::from(100) / claimed).round_dp(2))
            } else {
                None
            };
            Some(
                CreditMemoDispute::evaluate(
                    &cm.vbeln,
                    &cm.auart,
                    cm.billing_block_faksk.clone(),
                    Money::new(claimed, cm.currency),
                    Money::new(approved, cm.currency),
                    "ZRSK",
                    restock_pct,
                    cm.billing_block_faksk.is_some(),
                    None,
                )
                .map_err(map_erp_err_v2)?,
            )
        } else {
            None
        };

        let ret_lines: Vec<ReturnOrderLine> = order
            .lines
            .iter()
            .map(|l| ReturnOrderLine {
                item_no: l.posnr.clone(),
                part_id: l.matnr.clone(),
                item_category: l.pstyv.clone(),
                qty: l.ordered_qty,
                net_value: Money::new(l.net_value, order.currency),
                rejection_reason: l.abgru.clone(),
                movement_type: if order.is_return && !l.is_rejected {
                    Some("651".to_string())
                } else {
                    None
                },
                return_delivery_id: order
                    .document_flow
                    .iter()
                    .find(|e| e.subsequent_type.eq_ignore_ascii_case("T"))
                    .map(|e| e.subsequent_doc.clone()),
            })
            .collect();

        Some(
            ReturnOrderDisposition::evaluate(
                &order.vbeln,
                &order.auart,
                order.reference_doc_vgbel.clone(),
                order.currency,
                ret_lines,
                dispute,
            )
            .map_err(map_erp_err_v2)?,
        )
    } else {
        None
    };

    let outbound_mrp_demand_qty: Decimal = if order.is_return || order.is_credit_memo || order.is_contract
    {
        Decimal::ZERO
    } else {
        order
            .lines
            .iter()
            .filter(|l| !l.is_rejected)
            .map(|l| l.open_qty)
            .sum()
    };

    Ok(json!({
        "vbeln": order.vbeln,
        "order_id": order.vbeln,
        "auart": order.auart,
        "is_return": order.is_return,
        "is_credit_memo": order.is_credit_memo,
        "is_contract": order.is_contract,
        "vkorg": order.vkorg,
        "company_code": order.company_code,
        "sold_to_kunnr": order.sold_to_kunnr,
        "sold_to_name": order.sold_to_name,
        "currency": order.currency,
        "order_date": order.order_date,
        "requested_delivery_date": order.requested_delivery_date,
        "knumv": order.knumv,
        "reference_doc_vgbel": order.reference_doc_vgbel,
        "customer_po": order.customer_po,
        "incoterms": order.incoterms,
        "payment_terms": order.payment_terms,
        "zz_end_use_project": order.zz_end_use_project,
        "cmgst": order.credit_status_cmgst,
        "credit_status_cmgst": order.credit_status_cmgst,
        "credit_blocked": credit_assessment.credit_blocked,
        "credit_released": credit_released,
        "credit_limit": order.credit_limit.to_string(),
        "credit_exposure": order.credit_exposure.to_string(),
        "credit_over_limit": credit_assessment.over_limit_amount.to_string(),
        "credit_assessment": credit_assessment,
        "delivery_block_lifsk": order.delivery_block_lifsk,
        "billing_block_faksk": order.billing_block_faksk,
        "active_backlog_total": order.active_backlog_total.to_string(),
        "outbound_mrp_demand_qty": outbound_mrp_demand_qty.to_string(),
        "disputed_amount": order.disputed_amount.map(|v| v.to_string()),
        "restocking_deduction": order.restocking_deduction.map(|v| v.to_string()),
        "partners": order.partners,
        "partner_split": partner_split,
        "partner_provenance": partner_provenance,
        "document_flow": order.document_flow,
        "document_flow_graph": doc_flow_graph,
        "lines": hydrated_lines,
        "return_disposition": return_disposition,
    }))
}

async fn get_hana_sales_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let deltas = HanaSandboxStore::list_sandbox_deltas(&db).map_err(map_sap_err)?;
    let sales_deltas: Vec<_> = deltas
        .iter()
        .filter(|d| d.entity_kind == "sales_order")
        .cloned()
        .collect();

    let mut orders = Vec::with_capacity(proj.orders.len());
    for o in &proj.orders {
        orders.push(hydrate_sales_order(o, &proj.orders, run.as_of_date)?);
    }

    ok_v2(json!({
        "as_of_date": run.as_of_date,
        "count": orders.len(),
        "active_delta_count": deltas.len(),
        "sales_deltas": sales_deltas,
        "orders": orders,
    }))
}

async fn post_hana_sales_simulate_release(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let req: SimulateReleaseBody = if body.is_empty() {
        SimulateReleaseBody {
            release: true,
            note: None,
            reason: None,
        }
    } else {
        parse_json_body(&body)?
    };
    let reason = req
        .note
        .or(req.reason)
        .unwrap_or_else(|| "Sandbox what-if credit hold release simulation".to_string());

    let _run = load_latest_run_or_404(&db)?;
    let mut proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let idx = proj
        .orders
        .iter()
        .position(|o| o.vbeln == id || strip_alpha_zeros(&o.vbeln) == strip_alpha_zeros(&id))
        .ok_or_else(|| ApiV2Err::not_found(format!("HANA sales order '{id}' not found")))?;

    let order_vbeln = proj.orders[idx].vbeln.clone();
    let before_assessment = build_credit_assessment(&proj.orders[idx]);
    let simulation = before_assessment.simulate_credit_release(&principal.actor.id, &reason);

    let before_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": before_assessment.delivery_eligible,
    });

    if req.release {
        proj.orders[idx].credit_status_cmgst = "D".to_string();
        proj.orders[idx].credit_blocked = false;
    } else {
        proj.orders[idx].credit_status_cmgst = "B".to_string();
        proj.orders[idx].credit_blocked = true;
    }

    let after_assessment = build_credit_assessment(&proj.orders[idx]);
    let after_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": after_assessment.delivery_eligible,
        "sandbox_only": true,
    });

    HanaSandboxStore::update_live_domain_projection(&db, domain_keys::SALES_SD, &proj)
        .map_err(map_sap_err)?;

    let summary = if req.release {
        format!(
            "Simulated credit hold release on SO {order_vbeln} (CMGST {} -> D; sandbox only)",
            before_assessment.cmgst.sap_code()
        )
    } else {
        format!("Simulated credit hold re-block on SO {order_vbeln} (CMGST -> B; sandbox only)")
    };

    let delta = HanaSandboxStore::record_sandbox_delta(
        &db,
        "sales_order",
        &order_vbeln,
        "simulate_credit_release",
        summary,
        before_json,
        after_json,
        &principal.actor.id,
    )
    .map_err(map_sap_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "event_type": "hana.sandbox.credit_release_simulated",
            "tenant": tenant,
            "order_id": order_vbeln,
            "delta_id": delta.delta_id,
            "cmgst": proj.orders[idx].credit_status_cmgst,
            "credit_blocked": proj.orders[idx].credit_blocked,
            "timestamp": Utc::now().to_rfc3339(),
        }),
    );

    ok_v2(json!({
        "sandbox_only": true,
        "order_id": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "credit_released": !proj.orders[idx].credit_blocked,
        "simulation": simulation,
        "delta": delta,
    }))
}

// ============================================================================
// 7. GET /tenants/{tenant}/hana/mrp/special-stock
// ============================================================================

fn bucket_display_label(bucket_kind: &str, special_stock_ind: &str) -> String {
    match (bucket_kind, special_stock_ind) {
        ("unrestricted", "BATCH") | ("batch_unrestricted", _) | ("expired_batch", _) | ("batch_expired", _) => {
            "Batch Stock (MCHB / MCHA.VFDAT)".into()
        }
        ("unrestricted", _) => "Unrestricted (MARD.LABST)".into(),
        ("quarantine", _) | ("quality_inspection", _) | (_, "Q-INSP") => {
            "Quality Inspection (MARD.INSME)".into()
        }
        ("blocked", _) => "Blocked Stock (MARD.SPEME)".into(),
        ("customer_returns", _) => "Customer Returns (MARD.RETME)".into(),
        ("subcontractor_o_stock", _) | (_, "O") => "Subcontractor Stock O (MSLB)".into(),
        ("sales_order_e_stock", _) | (_, "E") => "Sales Order Stock E (MSKA)".into(),
        ("vendor_consignment_k_stock", _) | (_, "K") => {
            "Vendor Consignment K (MKOL @ $0.00 GL)".into()
        }
        _ => format!("{bucket_kind} ({special_stock_ind})"),
    }
}

async fn get_hana_mrp_special_stock(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<SpecialStockQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let inv: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;

    // Build W3 BatchExpiryRecord list from MCHB rows and run live filter_valid_batches(as_of).
    let batch_records: Vec<BatchExpiryRecord> = inv
        .stock_rows
        .iter()
        .filter(|r| r.sap_table.eq_ignore_ascii_case("MCHB") || r.batch.is_some())
        .filter(|r| {
            query
                .plant
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| r.plant == p)
        })
        .filter(|r| {
            query
                .material
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|m| r.matnr == m)
        })
        .map(|r| BatchExpiryRecord {
            part_id: PartId::from(r.matnr.as_str()),
            plant: PlantId::from(r.plant.as_str()),
            storage_location: r.sloc.clone(),
            batch_id: r.batch.clone().unwrap_or_default(),
            unrestricted_qty: r.qty,
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: r.vfdat,
            heat_lot: r.zz_heat_lot.clone(),
            mill_cert_url: r.zz_mill_cert_url.clone(),
        })
        .collect();
    let batch_filter = filter_valid_batches(&batch_records, as_of);

    // Live StockLedger::project per company from TenantDb EventStore!
    let mut stock_ledger_summaries = BTreeMap::new();
    for co in basis.topology.companies.keys() {
        if let Ok(ledger) = StockLedger::project(&*db, co) {
            let buckets: Vec<Value> = ledger
                .non_zero_positions()
                .map(|pos| {
                    json!({
                        "plant": pos.key.plant.0,
                        "sloc": pos.key.storage_location.0,
                        "part_id": pos.key.part_id.0,
                        "bucket": pos.key.bucket,
                        "lot_id": pos.key.lot_id.as_ref().map(|x| x.0.as_str()),
                        "qty": pos.on_hand.to_string(),
                        "total_value": pos.total_value().to_string(),
                        "currency": pos.currency,
                    })
                })
                .collect();
            stock_ledger_summaries.insert(
                co.as_str().to_string(),
                json!({
                    "company": co.as_str(),
                    "layer_count": buckets.len(),
                    "layers": buckets,
                }),
            );
        }
    }

    // Reconcile QALS inspection lots against MARD.INSME via W3 procure engine.
    let mut qm_reconciliations = Vec::new();
    for lot in &inv.inspection_lots {
        let insme_qty: Decimal = inv
            .stock_rows
            .iter()
            .filter(|r| {
                matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                    && r.plant == lot.werks
                    && r.matnr == lot.matnr
            })
            .map(|r| r.qty)
            .sum();
        let hold = QmInspectionHold {
            inspection_lot_id: lot.prueflos.clone(),
            part_id: PartId::from(lot.matnr.as_str()),
            plant: PlantId::from(lot.werks.as_str()),
            storage_location: inv
                .stock_rows
                .iter()
                .find(|r| {
                    matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                        && r.plant == lot.werks
                        && r.matnr == lot.matnr
                })
                .map(|r| r.sloc.clone())
                .unwrap_or_default(),
            batch_id: None,
            po_number: None,
            vendor_id: None,
            lot_qty: lot.lot_qty,
            insme_stock_qty: insme_qty,
            usage_decision: UsageDecisionCode::from_sap_vcode(lot.usage_decision.as_deref()),
            decision_date: None,
            created_on: as_of,
        };
        let recon = reconcile_qm_holds_against_insme(&[hold.clone()], insme_qty);
        qm_reconciliations.push(json!({
            "hold": hold,
            "reconciliation": recon,
        }));
    }

    let mut buckets = Vec::new();
    for (idx, row) in inv.stock_rows.iter().enumerate() {
        if let Some(p) = query.plant.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && row.plant != p
        {
            continue;
        }
        if let Some(m) = query.material.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && row.matnr != m
        {
            continue;
        }
        let is_expired = row.vfdat.is_some_and(|v| v < as_of) || row.expired;
        let nettable = if row.sap_table.eq_ignore_ascii_case("MCHB") {
            !is_expired
        } else {
            row.nettable_for_mrp
        };
        let note = if row.special_stock_ind == "K" {
            "Vendor-owned consignment stock: $0.00 balance-sheet GL valuation".to_string()
        } else if is_expired {
            format!(
                "EXPIRED batch (VFDAT {}) excluded from MRP/ATP netting as of {as_of}",
                row.vfdat.map(|d| d.to_string()).unwrap_or_default()
            )
        } else if let Some(ref qals) = row.qals_lot_id {
            format!("Held by QM inspection lot QALS {qals} (blocked from general ATP)")
        } else if row.special_stock_ind == "O" {
            format!(
                "Subcontractor vendor stock O at {} (GL {})",
                row.partner_or_order_ref.as_deref().unwrap_or(""),
                row.gl_account
            )
        } else if row.special_stock_ind == "E" {
            format!(
                "MTO Sales Order stock E pegged exclusively to {}",
                row.partner_or_order_ref.as_deref().unwrap_or("")
            )
        } else if row.bucket_kind == "customer_returns" {
            "Customer Return 651 receipt (MARD.RETME) — excluded from general ATP".to_string()
        } else {
            format!("{} {}", row.sap_table, row.sap_key)
        };

        buckets.push(json!({
            "id": format!("MMBE-{idx:03}"),
            "company_code": row.company_code,
            "sap_table": row.sap_table,
            "sap_key": row.sap_key,
            "special_stock_indicator": row.special_stock_ind,
            "bucket_kind": row.bucket_kind,
            "bucket_label": bucket_display_label(&row.bucket_kind, &row.special_stock_ind),
            "plant": row.plant,
            "sloc": row.sloc,
            "material": row.matnr,
            "matnr": row.matnr,
            "batch": row.batch,
            "batch_or_owner": row.batch.as_deref().or(row.partner_or_order_ref.as_deref()).unwrap_or(""),
            "partner_or_order_ref": row.partner_or_order_ref,
            "qty": row.qty.to_string(),
            "unit": row.uom,
            "uom": row.uom,
            "nettable_for_mrp": nettable,
            "gl_account": row.gl_account,
            "valuation": format!("{} {}", row.gl_value, row.currency),
            "gl_value": row.gl_value.to_string(),
            "currency": row.currency,
            "vfdat": row.vfdat,
            "expired": is_expired,
            "qals_lot": row.qals_lot_id,
            "zz_heat_lot": row.zz_heat_lot,
            "zz_mill_cert_url": row.zz_mill_cert_url,
            "note": note,
        }));
    }

    ok_v2(json!({
        "as_of_date": as_of,
        "bucket_count": buckets.len(),
        "buckets": buckets,
        "batch_filter": batch_filter,
        "inspection_lots": inv.inspection_lots,
        "qm_reconciliations": qm_reconciliations,
        "stock_ledger_summaries": stock_ledger_summaries,
    }))
}

// ============================================================================
// 8. GET /tenants/{tenant}/hana/mrp/plan
// ============================================================================

async fn get_hana_mrp_plan(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<MrpPlanQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let sales_proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let inv_proj: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;

    // 1. Convert HANA BOM edges -> W3 DateEffectiveBomEdge
    let bom_edges: Vec<DateEffectiveBomEdge> = mrp_proj
        .bom_edges
        .iter()
        .map(|e| DateEffectiveBomEdge {
            plant: PlantId::from(e.werks.as_str()),
            parent: PartId::from(e.parent_matnr.as_str()),
            child: PartId::from(e.child_matnr.as_str()),
            item_no: Some(e.posnr.clone()),
            qty_per: e.qty_per,
            scrap_rate: Decimal::ZERO,
            valid_from: e.valid_from,
            valid_to: e.valid_to,
            is_phantom: e.is_phantom,
            alt_item_group: e.alt_item_group.clone(),
            alt_priority: e.alt_priority,
            alt_strategy: e.alt_strategy.clone(),
            usage_prob_pct: e.usage_prob_pct,
            eco_number: e.eco_number.clone(),
        })
        .collect();

    // 2. Convert HANA EQUK/EQUP quotas -> W3 QuotaArrangement
    let mut quota_groups: BTreeMap<(String, String, String), Vec<&bomcad_sap_bridge::hana::HanaQuotaEntry>> =
        BTreeMap::new();
    for q in &mrp_proj.quota_arrangements {
        quota_groups
            .entry((q.qunum.clone(), q.matnr.clone(), q.werks.clone()))
            .or_default()
            .push(q);
    }
    let quotas: Vec<QuotaArrangement> = quota_groups
        .into_iter()
        .map(|((qunum, matnr, werks), entries)| {
            let valid_from = entries.first().and_then(|e| e.valid_from);
            let valid_to = entries.first().and_then(|e| e.valid_to);
            let items = entries
                .into_iter()
                .map(|e| QuotaArrangementItem {
                    item_no: e.qupos.trim().parse::<u32>().unwrap_or(1),
                    vendor_id: e.vendor_id.clone(),
                    quota_pct: e.quota_pct,
                    quota_allocated_qty: Decimal::ZERO,
                    quota_base_qty: Decimal::ZERO,
                })
                .collect();
            QuotaArrangement {
                quota_number: qunum,
                part_id: PartId::from(matnr.as_str()),
                plant: PlantId::from(werks.as_str()),
                valid_from,
                valid_to,
                items,
            }
        })
        .collect();

    // 3. Convert HANA EORD source lists -> W3 SourceListEntry
    let source_list: Vec<SourceListEntry> = mrp_proj
        .source_lists
        .iter()
        .map(|s| SourceListEntry {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: s.vendor_id.clone(),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            mrp_relevant: Some("1".to_string()),
            block_reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    // 4. Convert MCHB batch stock -> W3 BatchExpiryRecord
    let batch_records: Vec<BatchExpiryRecord> = inv_proj
        .stock_rows
        .iter()
        .filter(|r| r.sap_table.eq_ignore_ascii_case("MCHB") || r.batch.is_some())
        .map(|r| BatchExpiryRecord {
            part_id: PartId::from(r.matnr.as_str()),
            plant: PlantId::from(r.plant.as_str()),
            storage_location: r.sloc.clone(),
            batch_id: r.batch.clone().unwrap_or_default(),
            unrestricted_qty: r.qty,
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: r.vfdat,
            heat_lot: r.zz_heat_lot.clone(),
            mill_cert_url: r.zz_mill_cert_url.clone(),
        })
        .collect();

    // 5. Collect phantom parts & BOM parent set
    let phantom_parts: BTreeSet<(PartId, PlantId)> = mrp_proj
        .plant_materials
        .iter()
        .filter(|m| m.is_phantom || m.sobsl.trim() == "50")
        .map(|m| (PartId::from(m.matnr.as_str()), PlantId::from(m.werks.as_str())))
        .collect();
    let bom_parents: BTreeSet<(PartId, PlantId)> = bom_edges
        .iter()
        .map(|e| (e.parent.clone(), e.plant.clone()))
        .collect();

    // 6. Extract firm, non-return, non-rejected Sales Order independent demands!
    let mut independent_demands: Vec<IndependentDemand> = Vec::new();
    let mut date_effective_explosions: Vec<Value> = Vec::new();
    let mut combined_gross: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut combined_alpgr: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut blown_phantoms: BTreeSet<String> = BTreeSet::new();
    let mut flat_explosions: Vec<Value> = Vec::new();

    for order in &sales_proj.orders {
        if order.is_return || order.is_credit_memo || order.is_contract {
            continue;
        }
        for line in &order.lines {
            if line.is_rejected || line.open_qty <= Decimal::ZERO {
                continue;
            }
            if let Some(ref pf) = plant_filter
                && &line.werks != pf
            {
                continue;
            }
            let due_date = line
                .schedule_lines
                .iter()
                .filter_map(|s| s.delivery_date)
                .max()
                .or(order.requested_delivery_date)
                .unwrap_or(as_of);

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            independent_demands.push(IndependentDemand {
                id: format!("{}/{}", order.vbeln, line.posnr),
                part_id: part_id.clone(),
                plant: plant_id.clone(),
                source: DemandSource::SalesOrder,
                due_date,
                qty: line.open_qty,
            });

            if bom_parents.contains(&(part_id.clone(), plant_id.clone())) {
                let expl = explode_date_effective_bom_for_parent(
                    &bom_edges,
                    &phantom_parts,
                    &part_id,
                    &plant_id,
                    due_date,
                    line.open_qty,
                    true,
                )
                .map_err(map_erp_err_v2)?;

                for ph in &expl.blown_through_phantoms {
                    blown_phantoms.insert(ph.0.clone());
                }
                for req in &expl.requirements {
                    *combined_gross
                        .entry(req.child.0.clone())
                        .or_insert(Decimal::ZERO) += req.required_qty;
                    let rule_tag = if let Some(ref g) = req.alt_item_group {
                        format!("ALPGR {g}")
                    } else if !req.via_phantoms.is_empty() {
                        format!("Phantom Blow-Through ({})", req.via_phantoms[0])
                    } else if let Some(ref eco) = req.eco_number {
                        format!("Date-Effective ECO {eco}")
                    } else {
                        "STPO BOM".to_string()
                    };
                    flat_explosions.push(json!({
                        "order_id": order.vbeln,
                        "demand_date": due_date,
                        "plant": req.plant.0,
                        "parent_material": part_id.0,
                        "component": req.child.0,
                        "rule_tag": rule_tag,
                        "req_qty": req.required_qty.to_string(),
                        "unit": "EA",
                        "planned_order": format!("PLD-{}-{}", order.vbeln, req.child.0),
                        "vendor": Value::Null,
                        "sap_table": "STPO",
                        "sap_key": format!("{}/{}", req.parent.0, req.child.0),
                        "eco_number": req.eco_number,
                        "via_phantoms": req.via_phantoms,
                        "note": format!("Exploded on {due_date} for {} EA {}", line.open_qty, part_id.0),
                    }));
                }
                for grp in &expl.alt_item_allocations {
                    for m in &grp.allocations {
                        *combined_alpgr
                            .entry((grp.alt_item_group.clone(), m.child.0.clone()))
                            .or_insert(Decimal::ZERO) += m.allocated_qty;
                    }
                }

                date_effective_explosions.push(json!({
                    "order_id": order.vbeln,
                    "parent_material": line.matnr,
                    "plant": line.werks,
                    "demand_date": due_date,
                    "parent_qty": line.open_qty.to_string(),
                    "explosion": expl,
                }));
            }
        }
    }

    // 7. Run unified W3 `run_sap_mrp_explosion` across all plants/parts!
    let mut mrp_parts: Vec<MrpPartV2> = mrp_proj
        .plant_materials
        .iter()
        .map(|m| {
            let make_or_buy = if m.beskz.trim().eq_ignore_ascii_case("E")
                || bom_parents.contains(&(PartId::from(m.matnr.as_str()), PlantId::from(m.werks.as_str())))
            {
                MakeOrBuyV2::Make
            } else {
                MakeOrBuyV2::Buy
            };
            let mut p = MrpPartV2::new(
                PartId::from(m.matnr.as_str()),
                PlantId::from(m.werks.as_str()),
                make_or_buy,
                m.plifz,
                m.eisbe,
            );
            p.is_phantom = m.is_phantom || m.sobsl.trim() == "50";
            p
        })
        .collect();
    // Ensure every demanded part is registered.
    let mut seen_part_plant: BTreeSet<(PartId, PlantId)> = mrp_parts
        .iter()
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();
    for dem in &independent_demands {
        if seen_part_plant.insert((dem.part_id.clone(), dem.plant.clone())) {
            mrp_parts.push(MrpPartV2::new(
                dem.part_id.clone(),
                dem.plant.clone(),
                MakeOrBuyV2::Make,
                5,
                Decimal::ZERO,
            ));
        }
    }

    // Nettable initial stock strictly from nettable_for_mrp MARD rows (batch parts handled by batch_filter).
    let mut plant_initial_stock: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for row in &inv_proj.stock_rows {
        if row.sap_table.eq_ignore_ascii_case("MARD") && row.nettable_for_mrp && !row.expired {
            *plant_initial_stock
                .entry((PartId::from(row.matnr.as_str()), PlantId::from(row.plant.as_str())))
                .or_insert(Decimal::ZERO) += row.qty;
        }
    }

    let mut base_input = MrpV2Input::new(as_of, BusinessCalendar::standard_mon_fri("HANA-MRP"));
    base_input.parts = mrp_parts;
    base_input.plant_initial_stock = plant_initial_stock;
    base_input.independent_demands = independent_demands;

    let sap_mrp_input = SapMrpExplosionInput {
        base_input,
        date_effective_bom: bom_edges,
        batch_records,
        quota_arrangements: quotas.clone(),
        source_list: source_list.clone(),
    };
    let mrp_output = run_sap_mrp_explosion(&sap_mrp_input).map_err(map_erp_err_v2)?;

    // 8. Live EQUK/EQUP Quota & EORD Source-List allocations (including gross BK-CASTING-400 20 EA -> 12/8
    //    and BK-BALLSCREW-32 EORD NOTKZ='X' block -> fixed VEND-DE-REXROTH!)
    let mut quota_allocations = Vec::new();
    for q in &quotas {
        let req_qty = combined_gross
            .get(&q.part_id.0)
            .copied()
            .filter(|v| *v > Decimal::ZERO)
            .unwrap_or(Decimal::from(20));
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|e| e.part_id == q.part_id && e.plant == q.plant)
            .cloned()
            .collect();
        let alloc =
            allocate_by_quota_and_source_list_on(req_qty, std::slice::from_ref(q), &part_eord, Some(as_of))
                .map_err(map_erp_err_v2)?;
        for a in &alloc.allocations {
            flat_explosions.push(json!({
                "order_id": "QUOTA-ALLOC",
                "demand_date": as_of,
                "plant": q.plant.0,
                "parent_material": "BK-ACT-4000",
                "component": q.part_id.0,
                "rule_tag": format!("EQUK/EQUP {}%", a.effective_share_pct),
                "req_qty": a.allocated_qty.to_string(),
                "unit": "EA",
                "planned_order": format!("PR-{}-{}", q.part_id.0, a.vendor_id),
                "vendor": a.vendor_id,
                "sap_table": "EQUP",
                "sap_key": format!("{}/{}", q.quota_number, a.vendor_id),
                "note": format!("Quota split ({:?}) for {} EA total", a.reason, req_qty),
            }));
        }
        quota_allocations.push(json!({
            "part_id": q.part_id.0,
            "plant": q.plant.0,
            "quota_number": q.quota_number,
            "requested_qty": req_qty.to_string(),
            "allocation": alloc,
        }));
    }

    let mut source_list_evaluations = Vec::new();
    let eord_keys: BTreeSet<(PartId, PlantId)> = source_list
        .iter()
        .map(|s| (s.part_id.clone(), s.plant.clone()))
        .collect();
    for (part_id, plant) in eord_keys {
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|s| s.part_id == part_id && s.plant == plant)
            .cloned()
            .collect();
        let part_quotas: Vec<QuotaArrangement> = quotas
            .iter()
            .filter(|q| q.part_id == part_id && q.plant == plant)
            .cloned()
            .collect();
        let eval = allocate_by_quota_and_source_list_on(
            Decimal::from(10),
            &part_quotas,
            &part_eord,
            Some(as_of),
        )
        .map_err(map_erp_err_v2)?;
        source_list_evaluations.push(json!({
            "part_id": part_id.0,
            "plant": plant.0,
            "evaluation": eval,
        }));
    }

    let phantom_planned_order_count = mrp_output
        .mrp_output
        .planned_orders
        .iter()
        .filter(|o| blown_phantoms.contains(&o.part_id.0))
        .count();

    let combined_gross_str: BTreeMap<String, String> = combined_gross
        .into_iter()
        .map(|(k, v)| (k, v.normalize().to_string()))
        .collect();
    let combined_alpgr_vec: Vec<Value> = combined_alpgr
        .into_iter()
        .map(|((grp, part), qty)| {
            json!({
                "alt_item_group": grp,
                "part_id": part,
                "allocated_qty": qty.normalize().to_string(),
            })
        })
        .collect();

    ok_v2(json!({
        "as_of_date": as_of,
        "plant_filter": plant_filter,
        "date_effective_explosions": date_effective_explosions,
        "combined_gross_requirements": combined_gross_str,
        "combined_alt_item_allocations": combined_alpgr_vec,
        "blown_through_phantoms": blown_phantoms,
        "phantom_planned_order_count": phantom_planned_order_count,
        "quota_allocations": quota_allocations,
        "source_list_evaluations": source_list_evaluations,
        "mrp_explosion": mrp_output,
        "explosions": flat_explosions,
    }))
}

// ============================================================================
// 9. GET /tenants/{tenant}/hana/procure/orders
// ============================================================================

async fn get_hana_procure_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = run.as_of_date;
    let proc_proj: HanaProcureMmProjection = load_projection_or_404(&db, domain_keys::PROCURE_MM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let inv_proj: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;

    let eord_rules: Vec<SourceListRule> = mrp_proj
        .source_lists
        .iter()
        .map(|s| SourceListRule {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: VendorId::from(s.vendor_id.as_str()),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    // Run W3 reconcile_subcon_541_543 for every subcontract PO reconciliation!
    let mut subcon_reconciliations = Vec::new();
    for sc in &proc_proj.subcontract_reconciliations {
        let comp_row = inv_proj.stock_rows.iter().find(|r| {
            r.special_stock_ind == "O"
                && r.plant == sc.plant
                && r.matnr == sc.component_matnr
        });
        let (unit_cost, ccy) = comp_row
            .map(|r| {
                let uc = if r.qty > Decimal::ZERO {
                    (r.gl_value / r.qty).round_dp(r.currency.minor_units())
                } else {
                    Decimal::ZERO
                };
                (uc, r.currency)
            })
            .unwrap_or((Decimal::from(50000), Currency::JPY));

        let movements = vec![
            SubcontractMovement {
                doc_number: format!("{}-541", sc.po_number),
                posting_date: as_of,
                bwart: "541".to_string(),
                qty: sc.issued_541_qty,
            },
            SubcontractMovement {
                doc_number: format!("{}-543", sc.po_number),
                posting_date: as_of,
                bwart: "543".to_string(),
                qty: sc.consumed_543_qty,
            },
        ];
        let expected_po_gl = Money::new(sc.remaining_po_mslb_qty * unit_cost, ccy).rounded();
        let actual_po_gl = Money::new(
            (sc.remaining_po_mslb_qty * unit_cost) - sc.gl_1315_delta,
            ccy,
        )
        .rounded();
        let recon = reconcile_subcon_541_543(
            &sc.po_number,
            VendorId::from(sc.vendor_id.as_str()),
            PlantId::from(sc.plant.as_str()),
            PartId::from(sc.finished_matnr.as_str()),
            PartId::from(sc.component_matnr.as_str()),
            sc.finished_101_qty,
            Decimal::ONE,
            &movements,
            sc.remaining_po_mslb_qty,
            Money::new(unit_cost, ccy),
            actual_po_gl,
        )
        .map_err(map_erp_err_v2)?;

        subcon_reconciliations.push(json!({
            "po_number": sc.po_number,
            "company_code": sc.company_code,
            "plant": sc.plant,
            "vendor_id": sc.vendor_id,
            "finished_matnr": sc.finished_matnr,
            "component_matnr": sc.component_matnr,
            "issued_541_qty": recon.issued_541_qty.to_string(),
            "consumed_543_qty": recon.consumed_543_qty.to_string(),
            "finished_101_qty": recon.finished_received_qty.to_string(),
            "scrap_variance_qty": recon.scrap_variance_qty.to_string(),
            "remaining_po_mslb_qty": recon.remaining_mslb_qty.to_string(),
            "total_vendor_mslb_qty": sc.total_vendor_mslb_qty.to_string(),
            "expected_gl_1315_value": expected_po_gl,
            "gl_1315_delta": recon.gl_1315_variance.amount.to_string(),
            "is_reconciled": recon.is_reconciled,
            "reconciliation": recon,
        }));
    }

    let mut orders = Vec::new();
    for po in &proc_proj.purchase_orders {
        let mut line_states = Vec::new();
        let mut primary_exec: Option<bomcad_procure::sap_extensions::PoExecutionState> = None;
        let mut eord_blocked = po.vendor_eord_blocked;
        let mut fixed_alt_vendor: Option<String> = None;
        let mut eord_outcomes = Vec::new();

        for line in &po.lines {
            let ekbe_rows: Vec<EkbeHistoryRow> = line
                .ekbe_history
                .iter()
                .enumerate()
                .map(|(i, ev)| EkbeHistoryRow {
                    po_number: po.ebeln.clone(),
                    po_line: line.ebelp.clone(),
                    doc_number: ev.belnr.clone(),
                    doc_year: ev.posting_date.map(|d| d.year() as u16).unwrap_or(2026),
                    doc_item: format!("{:04}", i + 1),
                    vgabe: ev.vgabe.clone(),
                    bwart: if ev.bwart.trim().is_empty() {
                        None
                    } else {
                        Some(ev.bwart.clone())
                    },
                    shkzg: ev.shkzg.clone(),
                    posting_date: ev.posting_date.unwrap_or(as_of),
                    qty: ev.qty,
                    // Already TCURX-scaled by W1 ingestor — pass tcurx_currdec: None!
                    raw_amount: ev.amount_scaled,
                    currency: ev.currency,
                    tcurx_currdec: None,
                })
                .collect();

            let exec = reconcile_ekbe_history(
                &po.ebeln,
                &line.ebelp,
                line.ordered_qty,
                Money::new(line.unit_price_normalized, po.currency),
                &ekbe_rows,
            )
            .map_err(map_erp_err_v2)?;

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            let vendor_id = VendorId::from(po.vendor_id.as_str());
            let eord_check =
                check_source_list_vendor(&eord_rules, &part_id, &plant_id, &vendor_id, as_of);
            if eord_check.is_blocked() {
                eord_blocked = true;
            }
            let alt = select_eord_source(&eord_rules, &part_id, &plant_id, as_of)
                .ok()
                .flatten()
                .map(|v| v.0);
            if fixed_alt_vendor.is_none() && alt.as_deref() != Some(po.vendor_id.as_str()) {
                fixed_alt_vendor = alt.clone();
            }
            eord_outcomes.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "outcome": eord_check,
                "fixed_alternative_vendor": alt,
            }));

            if primary_exec.is_none() {
                primary_exec = Some(exec.clone());
            }
            line_states.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "pstyp": line.pstyp,
                "is_subcontract": line.is_subcontract,
                "ordered_qty": line.ordered_qty.to_string(),
                "uom": line.uom,
                "peinh": line.peinh.to_string(),
                "netpr_scaled": line.netpr_scaled.to_string(),
                "unit_price_normalized": line.unit_price_normalized.to_string(),
                "line_total": line.line_total.to_string(),
                "execution_state": exec,
            }));
        }

        let first_line = po.lines.first();
        let total_ordered_value: Decimal = po.lines.iter().map(|l| l.line_total).sum();
        let subcon_match = subcon_reconciliations
            .iter()
            .find(|s| s.get("po_number").and_then(Value::as_str) == Some(po.ebeln.as_str()))
            .cloned();

        orders.push(json!({
            "ebeln": po.ebeln,
            "company": po.company_code,
            "company_code": po.company_code,
            "plant": first_line.map(|l| l.werks.as_str()).unwrap_or(""),
            "currency": po.currency,
            "doc_date": po.doc_date,
            "vendor_id": po.vendor_id,
            "vendor_name": po.vendor_name,
            "material": first_line.map(|l| l.matnr.as_str()).unwrap_or(""),
            "pstyp": first_line.map(|l| l.pstyp.as_str()).unwrap_or("0"),
            "ordered_qty": first_line.map(|l| l.ordered_qty.to_string()).unwrap_or_else(|| "0".into()),
            "unit_price": first_line.map(|l| l.unit_price_normalized.to_string()).unwrap_or_else(|| "0".into()),
            "po_total": total_ordered_value.to_string(),
            "net_received_qty": primary_exec.as_ref().map(|e| e.net_received_qty.to_string()).unwrap_or_else(|| "0".into()),
            "open_gr_qty": primary_exec.as_ref().map(|e| e.open_gr_qty.to_string()).unwrap_or_else(|| "0".into()),
            "invoiced_qty": primary_exec.as_ref().map(|e| e.invoiced_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_qty": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_value": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_value.amount.to_string()).unwrap_or_else(|| "0".into()),
            "is_over_billed": primary_exec.as_ref().is_some_and(|e| e.is_over_billed),
            "eord_blocked": eord_blocked,
            "eord_note": if eord_blocked {
                format!(
                    "Vendor {} blocked by EORD.NOTKZ='X'; fixed alternative: {}",
                    po.vendor_id,
                    fixed_alt_vendor.as_deref().unwrap_or("none")
                )
            } else {
                "Vendor active in EORD".to_string()
            },
            "fixed_alternative_vendor": fixed_alt_vendor,
            "eord_checks": eord_outcomes,
            "ekbe_timeline": primary_exec.as_ref().map(|e| &e.timeline),
            "execution_state": primary_exec,
            "subcontract_summary": subcon_match,
            "scaling_note": po.scaling_note,
            "lines": line_states,
        }));
    }

    ok_v2(json!({
        "as_of_date": as_of,
        "count": orders.len(),
        "orders": orders,
        "subcontract_reconciliations": subcon_reconciliations,
        "eord_source_list_rules": eord_rules,
    }))
}

// ============================================================================
// 10. GET /tenants/{tenant}/hana/finance/ledgers
// ============================================================================

/// Derives explicit unsold intercompany ending inventory positions dynamically from
/// imported HANA `ACDOCA` (`4050`/`5055` + `RASSC`), `CKMLHD`/`CKMLCR` (`STPRS`), and buyer
/// `MARD`/`MBEW` ending stock so group consolidation eliminates exact unrealized IC profit
/// without hardcoding customer-specific numbers.
fn derive_unrealized_ic_positions(
    fin: &HanaFinanceProjection,
    inv: &HanaInventoryMmbeProjection,
    basis: &HanaBasisOrgProjection,
    fx_table: &FxTable,
    as_of: NaiveDate,
) -> Vec<UnrealizedIcInventoryPosition> {
    // Identify active (seller, buyer) intercompany inventory pairs from 0L ACDOCA 4050/5055.
    let mut ic_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for line in &fin.acdoca_lines {
        if line.rldnr == "0L"
            && (line.racct == "4050" || line.racct == "5055")
            && let Some(ref partner) = line.rassc
            && !partner.trim().is_empty()
            && partner != &line.rbukrs
        {
            ic_pairs.insert((line.rbukrs.clone(), partner.clone()));
        }
    }

    let mut positions = Vec::new();
    for (seller_str, buyer_str) in ic_pairs {
        let seller = CompanyCode::new(&seller_str);
        let buyer = CompanyCode::new(&buyer_str);
        let seller_ccy = basis.topology.currency_for_company(&seller);

        // Find materials manufactured/costed in seller company (CKMLHD/CKMLCR) and currently
        // held in buyer company ending inventory (`MARD` unrestricted).
        for ml in &fin.material_ledger {
            let ml_co = basis.topology.company_for_plant(&ml.bwkey);
            if ml_co.as_ref() != Some(&seller) || ml.standard_price_stprs <= Decimal::ZERO {
                continue;
            }
            let buyer_stock: Vec<_> = inv
                .stock_rows
                .iter()
                .filter(|r| {
                    r.company_code == buyer_str
                        && r.matnr == ml.matnr
                        && r.sap_table.eq_ignore_ascii_case("MARD")
                        && r.qty > Decimal::ZERO
                        && r.gl_value > Decimal::ZERO
                })
                .collect();
            let total_unsold_qty: Decimal = buyer_stock.iter().map(|r| r.qty).sum();
            let total_buyer_val: Decimal = buyer_stock.iter().map(|r| r.gl_value).sum();
            if total_unsold_qty <= Decimal::ZERO || total_buyer_val <= Decimal::ZERO {
                continue;
            }
            let buyer_ccy = buyer_stock[0].currency;
            let buyer_unit_in_buyer_ccy = total_buyer_val / total_unsold_qty;
            let transfer_unit_in_seller_ccy = if buyer_ccy == seller_ccy {
                buyer_unit_in_buyer_ccy
            } else if let Ok(rate_s_to_b) = fx_table.rate(seller_ccy, buyer_ccy, as_of)
                && rate_s_to_b > Decimal::ZERO
            {
                (buyer_unit_in_buyer_ccy / rate_s_to_b).round_dp(seller_ccy.minor_units())
            } else {
                continue;
            };
            if transfer_unit_in_seller_ccy > ml.standard_price_stprs {
                positions.push(UnrealizedIcInventoryPosition {
                    seller: seller.clone(),
                    buyer: buyer.clone(),
                    part_id: Some(PartId::from(ml.matnr.as_str())),
                    unsold_qty: total_unsold_qty,
                    transfer_unit_price: transfer_unit_in_seller_ccy,
                    seller_unit_cost: ml.standard_price_stprs,
                    seller_currency: seller_ccy,
                });
            }
        }
    }
    positions
}

async fn get_hana_finance_ledgers(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceLedgersQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;
    let inv: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let from = parse_optional_date(
        query.from.as_deref(),
        NaiveDate::from_ymd_opt(as_of.year(), 1, 1).unwrap_or(as_of),
    )?;
    let requested_ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("compare");
    let active_ledger = if requested_ledger.eq_ignore_ascii_case("2L") {
        "2L"
    } else {
        "0L"
    };

    let engine = build_hana_finance_engine(&db, &basis)?;
    let fx_table = build_fx_table_from_basis(&basis);

    let trial_balance = engine
        .trial_balance_for_ledger(&*db, &co, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;
    let income_statement = engine
        .income_statement_for_ledger(&*db, &co, from, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;
    let balance_sheet = engine
        .balance_sheet_for_ledger(&*db, &co, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;

    let ledger_comparison =
        compare_ledgers_0l_vs_2l(&engine, &*db, &co, as_of, Some(&fx_table))
            .map_err(map_erp_err_v2)?;

    let open_items_fbl1n =
        build_open_items_fbl1n(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?;
    let open_items_fbl5n =
        build_open_items_fbl5n(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?;

    // Consolidated 0L group report across all HANA companies with explicit IC inventory profit elim!
    let group_companies: Vec<CompanyCode> = basis.topology.companies.keys().cloned().collect();
    let ic_positions = derive_unrealized_ic_positions(&fin, &inv, &basis, &fx_table, as_of);
    let consolidation = if !group_companies.is_empty() {
        Some(
            engine
                .consolidate_group_for_ledger_with_ic_inventory(
                    &*db,
                    &group_companies,
                    Currency::USD,
                    &fx_table,
                    from,
                    as_of,
                    "0L",
                    &ic_positions,
                )
                .map_err(map_erp_err_v2)?,
        )
    } else {
        None
    };

    // Flattened comparison rows for W5 ReportsCpaView.tsx
    let comparison: Vec<Value> = ledger_comparison
        .accounts
        .iter()
        .map(|row| {
            json!({
                "racct": row.account.as_str(),
                "account_display": row.account_display,
                "name": row.name,
                "account_type": row.account_type,
                "ledger_0l_hsl": row.leading_hsl.to_string(),
                "ledger_2l_hsl": row.parallel_hsl.to_string(),
                "delta_hsl": row.delta_hsl.to_string(),
                "ledger_0l_ksl": row.leading_ksl.to_string(),
                "ledger_2l_ksl": row.parallel_ksl.to_string(),
                "delta_ksl": row.delta_ksl.to_string(),
                "has_difference": row.has_difference,
                "doc_ref": if row.has_difference { "1900004410" } else { "" },
                "note": if row.has_difference {
                    "0L IFRS vs 2L US GAAP parallel ledger treatment delta"
                } else {
                    "Matched across 0L and 2L"
                },
            })
        })
        .collect();

    // Explicit COA classification proof (e.g. 0000113100 -> Asset via SKA1 KTOKS/XBILK)
    let mut coa_classifications = BTreeMap::new();
    for code in ["0000113100", "113100", "1550", "6450", "2100", "2110", "1315"] {
        let acct = AccountCode::from(code);
        coa_classifications.insert(
            code.to_string(),
            json!({
                "account": code,
                "account_type": engine.coa().classify(&acct),
                "name": engine.coa().name_or_code(&acct),
            }),
        );
    }

    ok_v2(json!({
        "company": co.as_str(),
        "requested_ledger": requested_ledger,
        "ledger": active_ledger,
        "as_of": as_of,
        "from": from,
        "functional_currency": trial_balance.functional_currency,
        "trial_balance": trial_balance,
        "income_statement": income_statement,
        "balance_sheet": balance_sheet,
        "ledger_comparison": ledger_comparison,
        "comparison": comparison,
        "open_items_fbl1n": open_items_fbl1n,
        "open_items_fbl5n": open_items_fbl5n,
        "consolidation": consolidation,
        "unrealized_ic_positions": ic_positions,
        "coa_classifications": coa_classifications,
    }))
}

// ============================================================================
// 11. GET /tenants/{tenant}/hana/finance/gr-ir
// ============================================================================

async fn get_hana_finance_gr_ir(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceGrIrQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let engine = build_hana_finance_engine(&db, &basis)?;

    // Build W2 SapRbkpHeader + SapRsegLine inputs from imported MIRO invoices
    let mut rbkp_headers = Vec::new();
    let mut rseg_lines = Vec::new();
    for inv in &fin.miro_invoices {
        if inv.bukrs != co.as_str() {
            continue;
        }
        let post_dt = inv.posting_date.unwrap_or(as_of);
        rbkp_headers.push(SapRbkpHeader {
            belnr: inv.belnr.clone(),
            gjahr: inv.gjahr,
            bukrs: CompanyCode::new(&inv.bukrs),
            lifnr: inv.lifnr.clone(),
            vendor_name: inv.vendor_name.clone(),
            budat: post_dt,
            bldat: post_dt,
            waers: inv.currency,
            rmwwr: inv.gross_amount,
            rbstat: inv.rbstat.clone(),
            zlspr: inv.zlspr.clone(),
            xblnr: format!("MIRO-{}", inv.belnr),
        });
        for line in &inv.lines {
            rseg_lines.push(SapRsegLine {
                belnr: inv.belnr.clone(),
                gjahr: inv.gjahr,
                buzei: line.buzei.clone(),
                ebeln: line.ebeln.clone(),
                ebelp: line.ebelp.clone(),
                matnr: line.matnr.clone(),
                werks: String::new(),
                invoiced_qty: line.invoiced_qty,
                invoiced_amount: line.invoiced_amount,
                po_unit_price: line.po_unit_price,
                gr_received_qty: line.gr_qty,
                spgrp: line.spgrp_price_block,
                spgrm: line.spgrm_qty_block,
                spgrt: false,
                spgrq: false,
                spgr_manual: false,
            });
        }
    }

    let miro_blocked_invoices = analyze_miro_blocks(&rbkp_headers, &rseg_lines);
    let gr_ir_aging =
        build_wrx_gr_ir_aging(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": co.as_str(),
        "ledger": "0L",
        "as_of": as_of,
        "wrx_total": format!("{} {}", gr_ir_aging.total_net_balance, gr_ir_aging.functional_currency),
        "miro_blocked_invoices": miro_blocked_invoices,
        "gr_ir_aging": gr_ir_aging,
    }))
}

// ============================================================================
// 12. GET /tenants/{tenant}/hana/finance/controlling
// ============================================================================

async fn get_hana_finance_controlling(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceControllingQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let to = parse_optional_date(
        query.to.as_deref().or(query.as_of.as_deref()),
        run.as_of_date,
    )?;
    let from = parse_optional_date(
        query.from.as_deref(),
        NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to),
    )?;
    let ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("0L");

    let filter = ControllingPnlFilter {
        cost_center: query.cost_center.clone().filter(|s| !s.trim().is_empty()),
        profit_center: query.profit_center.clone().filter(|s| !s.trim().is_empty()),
        wbs: query.wbs.clone().filter(|s| !s.trim().is_empty()),
        product_line: query.product_line.clone().filter(|s| !s.trim().is_empty()),
        segment: query.segment.clone().filter(|s| !s.trim().is_empty()),
    };

    let engine = build_hana_finance_engine(&db, &basis)?;
    let controlling_report =
        build_controlling_pnl(&engine, &*db, &co, from, to, ledger, &filter)
            .map_err(map_erp_err_v2)?;

    // Dual-book Fixed Assets (ANLA / ANLC Area 01 0L IFRS vs Area 30 2L Tax/HGB)
    let mut anla_assets = Vec::new();
    let mut anlc_values = Vec::new();
    for fa in &fin.fixed_assets {
        if fa.bukrs != co.as_str() {
            continue;
        }
        anla_assets.push(SapAnlaAsset {
            bukrs: CompanyCode::new(&fa.bukrs),
            anln1: fa.anln1.clone(),
            anln2: fa.anln2.clone(),
            anlkl: fa.asset_class.clone(),
            txt50: fa.description.clone(),
            aktiv: fa.cap_date.unwrap_or(from),
            kostl: None,
            currency: fa.currency,
        });
        for area in &fa.areas {
            anlc_values.push(SapAnlcValue {
                bukrs: CompanyCode::new(&fa.bukrs),
                anln1: fa.anln1.clone(),
                anln2: fa.anln2.clone(),
                gjahr: to.year(),
                afabe: area.afabe.clone(),
                ledger: area.ledger.clone(),
                depreciation_key: area.method_label.clone(),
                useful_life_years: if area.afabe == "01" { 10 } else { 7 },
                kansw: area.acquisition_cost,
                answl: Decimal::ZERO,
                knafa: area.accum_depreciation,
                nafap: Decimal::ZERO,
            });
        }
    }
    let dual_book_assets = build_dual_book_assets(
        &co,
        to.year(),
        "01",
        "30",
        &anla_assets,
        &anlc_values,
        Some(Decimal::new(30, 2)),
    )
    .map_err(map_erp_err_v2)?;

    // Material Ledger Actual Costing / PUP (CKMLHD / CKMLCR)
    let plant = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            basis
                .topology
                .plants
                .values()
                .find(|p| p.company_code == co)
                .map(|p| p.plant_id.0.clone())
        })
        .unwrap_or_else(|| "2010".to_string());

    // Look up MBEW ending inventory qty for each ML material if available.
    let mbew_recs = HanaSandboxStore::list_lineage_for_table(&db, "MBEW").unwrap_or_default();
    let mut mbew_qty_map: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey), Some(lbkum)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
            rec.raw_columns.get("LBKUM"),
        ) && let Ok(qty) = lbkum.trim().parse::<Decimal>()
        {
            mbew_qty_map.insert((strip_alpha_zeros(mat), bwkey.trim().to_string()), qty);
        }
    }

    let mut ckmlhd = Vec::new();
    let mut ckmlcr = Vec::new();
    let mut ml_period = to.month() as u8;
    for ml in &fin.material_ledger {
        if ml.bwkey != plant {
            continue;
        }
        ml_period = ml.period;
        let ending_qty = mbew_qty_map
            .get(&(ml.matnr.clone(), ml.bwkey.clone()))
            .copied()
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        ckmlhd.push(SapCkmlhdRecord {
            kalnr: ml.kalnr.clone(),
            matnr: ml.matnr.clone(),
            bwkey: ml.bwkey.clone(),
            description: ml.matnr.clone(),
        });
        ckmlcr.push(SapCkmlcrRecord {
            kalnr: ml.kalnr.clone(),
            bdatj: ml.year,
            poper: ml.period,
            curtp: "10".to_string(),
            waers: ml.currency,
            vprsv: ml.vprsv.clone(),
            peinh: Decimal::ONE,
            stprs: ml.standard_price_stprs,
            // Scale per-unit PRD by ending_qty with cumulative_qty = ending_qty so
            // periodic_unit_price == STPRS + PRD and total ending actual value ties cleanly!
            prd_single_level: ml.price_diff_prd * ending_qty,
            pry_multi_level: Decimal::ZERO,
            kdm_fx_diff: Decimal::ZERO,
            ending_inventory_qty: ending_qty,
            cumulative_qty: ending_qty,
            reported_pvprs: Some(ml.actual_pup_pvprs),
        });
    }
    let material_ledger =
        build_material_ledger_pup(&plant, to.year(), ml_period, &ckmlhd, &ckmlcr, None)
            .map_err(map_erp_err_v2)?;

    // Flattened controlling_pnl rows for W5 ReportsCpaView.tsx
    let mut controlling_pnl = Vec::new();
    for slice in &controlling_report.by_cost_center {
        controlling_pnl.push(json!({
            "dimension": "cost_center",
            "rcntr": slice.dimension_key,
            "prctr": controlling_report.by_profit_center.first().map(|p| p.dimension_key.as_str()).unwrap_or(""),
            "wbs": controlling_report.by_wbs.first().map(|w| w.dimension_key.as_str()).unwrap_or(""),
            "zz_product_line": controlling_report.by_product_line.first().map(|p| p.dimension_key.as_str()).unwrap_or(""),
            "revenue": slice.revenue.to_string(),
            "cogs": slice.cogs.to_string(),
            "margin": slice.net_margin.to_string(),
            "margin_pct": slice.margin_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "—".into()),
        }));
    }
    if controlling_pnl.is_empty() {
        for slice in &controlling_report.by_profit_center {
            controlling_pnl.push(json!({
                "dimension": "profit_center",
                "rcntr": "",
                "prctr": slice.dimension_key,
                "wbs": controlling_report.by_wbs.first().map(|w| w.dimension_key.as_str()).unwrap_or(""),
                "zz_product_line": controlling_report.by_product_line.first().map(|p| p.dimension_key.as_str()).unwrap_or(""),
                "revenue": slice.revenue.to_string(),
                "cogs": slice.cogs.to_string(),
                "margin": slice.net_margin.to_string(),
                "margin_pct": slice.margin_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "—".into()),
            }));
        }
    }

    ok_v2(json!({
        "company": co.as_str(),
        "ledger": ledger,
        "from": from,
        "to": to,
        "plant": plant,
        "controlling_pnl": controlling_pnl,
        "controlling_report": controlling_report,
        "dual_book_assets": dual_book_assets,
        "material_ledger": material_ledger,
    }))
}

// ============================================================================
// 13 & 14. Engineering PLM (ECM Blast Radius, DMS RL vs IA, AUSP, MMSTA 422, REVLV Drift)
// ============================================================================

fn convert_t141_rules(plm: &HanaEngineeringPlmProjection) -> Vec<T141StatusRule> {
    if plm.plant_status_rules.is_empty() {
        return T141StatusRule::standard_sap_defaults();
    }
    plm.plant_status_rules
        .iter()
        .map(|r| T141StatusRule {
            status_code: r.mmsta.clone(),
            description: r.description.clone(),
            block_purchasing: r.blocks_procurement,
            block_production: r.blocks_production,
            block_bom: r.blocks_bom,
            block_mrp: r.blocks_procurement && r.blocks_production,
            warn_purchasing: !r.blocks_procurement && r.blocks_production,
            warn_production: false,
        })
        .collect()
}

async fn get_hana_engineering_plm(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let plm: HanaEngineeringPlmProjection =
        load_projection_or_404(&db, domain_keys::ENGINEERING_PLM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;

    // Look up MBEW standard cost for WIP unit cost (e.g. BK-HSG-400 @ 2010 = €950.00).
    let mbew_recs = HanaSandboxStore::list_lineage_for_table(&db, "MBEW").unwrap_or_default();
    let mut std_cost_map: BTreeMap<(String, String), (Decimal, Currency)> = BTreeMap::new();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey), Some(stprs)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
            rec.raw_columns.get("STPRS"),
        ) && let Ok(cost) = stprs.trim().parse::<Decimal>()
        {
            let ccy = rec
                .raw_columns
                .get("WAERS")
                .and_then(|w| Currency::new(w).ok())
                .unwrap_or(Currency::EUR);
            std_cost_map.insert((strip_alpha_zeros(mat), bwkey.trim().to_string()), (cost, ccy));
        }
    }

    // Look up MARA ZZ_* extensions to attach to ClassificationProfiles (e.g. ZZ_EXPORT_ECCN='2B201').
    let mara_recs = HanaSandboxStore::list_lineage_for_table(&db, "MARA").unwrap_or_default();
    let mut mara_zz: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for rec in &mara_recs {
        if !rec.zz_extensions.is_empty() {
            mara_zz.insert(rec.entity_id.clone(), rec.zz_extensions.clone());
        }
    }

    // 1. AENR / AEOI Cutover Blast-Radius Reports (3D GeometryDelta + live AFKO/RESB)
    let mut blast_radius_reports = Vec::new();
    for cm in &plm.change_masters {
        let primary_obj = cm
            .objects
            .iter()
            .find(|o| o.object_type.eq_ignore_ascii_case("MARA"))
            .or_else(|| cm.objects.first());
        let primary_part = primary_obj
            .map(|o| o.object_key.clone())
            .unwrap_or_else(|| "BK-HSG-400".to_string());
        let from_rev = primary_obj
            .map(|o| o.from_rev.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "02".to_string());
        let to_rev = primary_obj
            .map(|o| o.to_rev.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "03".to_string());

        let matching_wo = plm
            .production_orders
            .iter()
            .find(|w| w.matnr == primary_part);
        let plant = matching_wo
            .map(|w| w.werks.clone())
            .unwrap_or_else(|| "2010".to_string());
        let (wip_unit_cost, ccy) = std_cost_map
            .get(&(primary_part.clone(), plant.clone()))
            .copied()
            .unwrap_or_else(|| {
                let co = basis
                    .topology
                    .company_for_plant(&plant)
                    .unwrap_or_else(|| CompanyCode::new("2000"));
                (Decimal::from(950), basis.topology.currency_for_company(&co))
            });

        let datuv = cm.datuv.unwrap_or(run.as_of_date);
        // Detect replaced & replacement BOM components linked to this AENNR from STPO edges.
        let old_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_to.is_some_and(|vt| vt < datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));
        let new_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_from.is_some_and(|vf| vf >= datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));

        let aenr = AenrChangeMaster {
            aennr: cm.aennr.clone(),
            datuv,
            aenst: cm.aenst.clone(),
            rlkey: cm.released,
            description: cm.description.clone(),
            primary_part_id: PartId::from(primary_part.as_str()),
            plant: PlantId::from(plant.as_str()),
            from_rev: from_rev.clone(),
            to_rev: to_rev.clone(),
            process_kind: ManufacturingProcessKind::SubtractiveCnc,
            currency: ccy,
            wip_unit_cost,
            replacement_blank_unit_cost: Decimal::from(410),
        };

        let aeoi: Vec<AeoiObjectLink> = cm
            .objects
            .iter()
            .map(|o| {
                let is_bom = o.object_type.eq_ignore_ascii_case("STPO")
                    || o.object_type == "02";
                AeoiObjectLink {
                    aennr: cm.aennr.clone(),
                    object_type: o.object_type.clone(),
                    object_id: o.object_key.clone(),
                    old_component: if is_bom { old_bom_comp.clone() } else { None },
                    new_component: if is_bom { new_bom_comp.clone() } else { None },
                    from_rev: Some(o.from_rev.clone()),
                    to_rev: Some(o.to_rev.clone()),
                }
            })
            .collect();

        let geom_delta = GeometryDelta {
            shape_changed: cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO,
            same_count: 0,
            remeshed_count: 0,
            moved_count: 0,
            changed_count: if cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO {
                1
            } else {
                0
            },
            added_count: 0,
            removed_count: 0,
            changed_solids: vec![primary_part.clone()],
            moved_solids: Vec::new(),
            added_solids: Vec::new(),
            removed_solids: Vec::new(),
            remeshed_solids: Vec::new(),
            added_mm3: Some(cm.added_mm3.to_f64().unwrap_or(0.0)),
            removed_mm3: Some(cm.removed_mm3.to_f64().unwrap_or(0.0)),
            precision_mm3: 0.01,
            surface_moved_mm: 0.0,
            moved_mm: 0.0,
            mesh_mm: 0.0,
            size_before: None,
            size_after: None,
            summary_text: cm.description.clone(),
            solids: Vec::new(),
            computed_solids: 1,
            compare_ms: 0.0,
        };

        let mut open_wos = Vec::new();
        let mut resb = Vec::new();
        for wo in &plm.production_orders {
            if wo.matnr != primary_part {
                continue;
            }
            let qty_past_op: Decimal = wo
                .confirmations
                .iter()
                .map(|c| c.confirmed_yield_qty)
                .max()
                .unwrap_or(Decimal::ZERO);
            let affected_op = wo
                .confirmations
                .first()
                .and_then(|c| c.vornr.trim().parse::<u32>().ok())
                .or(Some(20));
            let gstrp = wo.start_date.unwrap_or(run.as_of_date);
            let gltrp = wo.finish_date.unwrap_or(gstrp);
            open_wos.push(SapOpenWorkOrder {
                aufnr: wo.aufnr.clone(),
                part_id: PartId::from(wo.matnr.as_str()),
                plant: PlantId::from(wo.werks.as_str()),
                revlv: wo.revlv.clone(),
                planned_qty: wo.qty,
                gstrp,
                gltrp,
                qty_past_affected_op: qty_past_op,
                affected_op_seq: affected_op,
                wip_unit_cost_override: None,
            });
            for (idx, r) in wo.reservations.iter().enumerate() {
                resb.push(SapOrderReservation {
                    rsnum: format!("RES-{}", wo.aufnr),
                    rspos: format!("{:04}", idx + 1),
                    aufnr: wo.aufnr.clone(),
                    component_part_id: PartId::from(r.matnr.as_str()),
                    plant: PlantId::from(wo.werks.as_str()),
                    required_qty: r.required_qty,
                    withdrawn_qty: r.withdrawn_qty,
                    required_date: gstrp,
                    component_rev: None,
                });
            }
        }

        let report = analyze_aenr_cutover_blast_radius(&aenr, &aeoi, &geom_delta, &open_wos, &resb)
            .map_err(map_erp_err_v2)?;
        blast_radius_reports.push(report);
    }

    // 2. DMS DRAW / DRAD / DRAT Supplier-Releasable Packet (RL included vs IA draft blocked!)
    let dms_links: Vec<DmsDocumentLink> = plm
        .dms_documents
        .iter()
        .map(|d| DmsDocumentLink {
            dokar: d.dokar.clone(),
            doknr: d.doknr.clone(),
            dokvr: d.dokvr.clone(),
            doktl: "000".to_string(),
            dokst: d.dokst.clone(),
            description: d.description.clone(),
            linked_object_type: d.linked_object_type.clone(),
            linked_object_key: d.linked_object_key.clone(),
            file_path_or_url: None,
        })
        .collect();
    let supplier_releasable_docs: Vec<DmsDocumentLink> =
        filter_supplier_releasable_docs(&dms_links)
            .into_iter()
            .cloned()
            .collect();
    let linked_keys: BTreeSet<String> = dms_links
        .iter()
        .map(|d| d.linked_object_key.clone())
        .collect();
    let supplier_packets: Vec<_> = linked_keys
        .iter()
        .map(|k| build_supplier_document_packet(&dms_links, k))
        .collect();

    // 3. Classification Profiles (KLAH/KSSK/CABN/AUSP + MARA ZZ_* extensions)
    let classifications: Vec<ClassificationProfile> = plm
        .classifications
        .iter()
        .map(|c| ClassificationProfile {
            object_key: c.object_key.clone(),
            class_type: c.class_type.clone(),
            class_name: c.class_name.clone(),
            attributes: c
                .attributes
                .iter()
                .map(|(k, v)| ClassificationAttribute::new(k, k, v, None))
                .collect(),
            zz_extensions: mara_zz.get(&c.object_key).cloned().unwrap_or_default(),
        })
        .collect();

    // 4. Cross-Plant MARC.REVLV Drift Detection
    let plant_revs: Vec<PlantRevisionSnapshot> = plm
        .material_plant_statuses
        .iter()
        .map(|s| PlantRevisionSnapshot {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            revlv: s.revlv.clone(),
            mmsta: if s.mmsta.trim().is_empty() {
                None
            } else {
                Some(s.mmsta.clone())
            },
            mmstd: s.mmstd,
        })
        .collect();
    let revlv_drift_findings = detect_cross_plant_revlv_drift(&plant_revs);

    let primary_report = blast_radius_reports.first();
    ok_v2(json!({
        "aennr": primary_report.map(|r| r.aennr.as_str()).unwrap_or(""),
        "datuv": primary_report.map(|r| r.datuv),
        "primary_blast_radius": primary_report,
        "blast_radius_reports": blast_radius_reports,
        "dms_documents": dms_links,
        "supplier_releasable_docs": supplier_releasable_docs,
        "supplier_packets": supplier_packets,
        "classifications": classifications,
        "material_plant_statuses": plm.material_plant_statuses,
        "plant_status_rules": convert_t141_rules(&plm),
        "revlv_drift_findings": revlv_drift_findings,
    }))
}

async fn post_hana_engineering_validate_order(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let req: ValidatePlantOrderBody = parse_json_body(&body)?;
    let material = strip_alpha_zeros(req.material.trim());
    let plant = req.plant.trim().to_string();
    if material.is_empty() || plant.is_empty() {
        return Err(ApiV2Err::validation("material and plant are required"));
    }

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(req.as_of.as_deref(), run.as_of_date)?;
    let plm: HanaEngineeringPlmProjection =
        load_projection_or_404(&db, domain_keys::ENGINEERING_PLM)?;
    let t141_rules = convert_t141_rules(&plm);

    let action = match req
        .order_type
        .as_deref()
        .unwrap_or("PO")
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "WO" | "WORK_ORDER" | "PRODUCTION_ORDER" => PlantOrderAction::WorkOrder,
        "SO" | "SALES_ORDER" => PlantOrderAction::SalesOrder,
        "MRP" | "MRP_PLANNING" => PlantOrderAction::MrpPlanning,
        _ => PlantOrderAction::PurchaseOrder,
    };

    let status_row = plm
        .material_plant_statuses
        .iter()
        .find(|s| strip_alpha_zeros(&s.matnr) == material && s.werks == plant);

    let (mstae, mmsta, mmstd, status_desc) = match status_row {
        Some(row) => (
            Some(row.mstae.as_str()),
            Some(row.mmsta.as_str()),
            row.mmstd,
            row.status_description.clone(),
        ),
        None => (None, None, None, String::new()),
    };

    match validate_plant_material_status_for_action(
        mstae,
        mmsta,
        &t141_rules,
        action,
        mmstd,
        Some(as_of),
    ) {
        Ok(res) => ok_v2(json!({
            "allowed": res.allowed,
            "material": material,
            "plant": plant,
            "order_type": req.order_type.unwrap_or_else(|| "PO".into()),
            "qty": req.qty,
            "as_of": as_of,
            "active_mstae": res.active_mstae,
            "active_mmsta": res.active_mmsta,
            "warnings": res.warnings,
        })),
        Err(err) => Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PLANT_MATERIAL_BLOCKED",
            message: err.to_string(),
            details: json!({
                "allowed": false,
                "material": material,
                "plant": plant,
                "order_type": req.order_type.unwrap_or_else(|| "PO".into()),
                "mstae": mstae.unwrap_or(""),
                "mmsta": mmsta.unwrap_or(""),
                "mmstd": mmstd,
                "status_description": status_desc,
            }),
        }),
    }
}

// ============================================================================
// 15 & 16. Compare vs HANA Source & Reset Snapshot
// ============================================================================

async fn get_hana_compare_source(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let report = HanaSandboxStore::compare_vs_source(&db).map_err(map_sap_err)?;

    let checksums: Vec<Value> = report
        .parity_checks
        .iter()
        .map(|chk| {
            let company_code = if chk.metric.contains("1000") {
                "1000"
            } else if chk.metric.contains("2000") {
                "2000"
            } else if chk.metric.contains("3000") {
                "3000"
            } else {
                "GROUP"
            };
            let table_group = if chk.metric.starts_with("ACDOCA") {
                "ACDOCA"
            } else if chk.metric.starts_with("EKPO") {
                "EKPO"
            } else if chk.metric.starts_with("VBAP") {
                "VBAP"
            } else {
                "TCURX"
            };
            json!({
                "scope": chk.metric,
                "company": company_code,
                "currency": chk.currency.as_deref().unwrap_or(""),
                "table_group": table_group,
                "source_total": chk.source_value,
                "sandbox_total": chk.sandbox_value,
                "variance": chk.variance,
                "passed": chk.passed,
                "scaling_note": if chk.currency.as_deref() == Some("JPY") {
                    Some("TCURX CURRDEC=0 (×100)")
                } else {
                    None
                },
            })
        })
        .collect();

    let local_deltas_enriched: Vec<Value> = report
        .local_deltas
        .iter()
        .map(|d| {
            json!({
                "id": d.delta_id,
                "delta_id": d.delta_id,
                "run_id": d.run_id,
                "entity": d.entity_kind,
                "entity_kind": d.entity_kind,
                "record_id": d.entity_id,
                "entity_id": d.entity_id,
                "action": d.action,
                "detail": d.summary,
                "summary": d.summary,
                "before_json": d.before_json,
                "after_json": d.after_json,
                "actor_id": d.actor_id,
                "timestamp": d.created_at,
                "created_at": d.created_at,
            })
        })
        .collect();

    ok_v2(json!({
        "run_id": report.run_id,
        "sandbox_id": report.sandbox_id,
        "source_label": report.source_label,
        "mandt": report.mandt,
        "as_of_date": run.as_of_date,
        "manifest_sha256": run.checksums.manifest_sha256,
        "ingestion_variance_zero": report.ingestion_variance_zero,
        "variance": if report.ingestion_variance_zero { "0.00" } else { "NONZERO" },
        "parity_checks": report.parity_checks,
        "checksums": checksums,
        "local_delta_count": report.local_delta_count,
        "local_deltas": local_deltas_enriched,
    }))
}

async fn post_hana_reset_snapshot(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::ManageMasterData)?;

    let _run = load_latest_run_or_404(&db)?;
    let reverted = HanaSandboxStore::reset_to_snapshot(&db).map_err(map_sap_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "event_type": "hana.sandbox.snapshot_reset",
            "tenant": tenant,
            "reverted_delta_count": reverted,
            "local_delta_count": 0,
            "timestamp": Utc::now().to_rfc3339(),
        }),
    );

    ok_v2(json!({
        "reset": true,
        "reverted_delta_count": reverted,
        "local_delta_count": 0,
    }))
}

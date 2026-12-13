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

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use bomcad_erp_core::{Currency, Permission, PlantId};
use bomcad_integrations::migrate::{
    ExpectedTrialBalance, QuickBooksFormat, QuickBooksImportOptions, QuickBooksImporter,
    SapCutoverImporter, SapCutoverOptions,
};
use bomcad_master::{CompanyRecord, MasterStore};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{
    enforce_tenant_write, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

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
    /// `"auto"`, `"iif"`, `"csv"`, or `"qbo_json"` (also accepts `"qbo-json"`).
    #[serde(default = "default_qb_format")]
    pub format: String,
    /// Raw text payload (`.IIF`, CSV, or QBO JSON text).
    #[serde(default)]
    pub payload: Option<String>,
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

    enforce_tenant_write(&principal, &company, None, Permission::ManageMasterData)?;
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let format = QuickBooksFormat::from_str(&req.format).map_err(map_erp_err_v2)?;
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

    let report = if !req.files.is_empty() {
        QuickBooksImporter::import_files_map(&req.files, &db, None, &opts)
            .map_err(map_erp_err_v2)?
    } else if let Some(ref raw_payload) = req.payload {
        QuickBooksImporter::import_payload(raw_payload, &db, &opts).map_err(map_erp_err_v2)?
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
            "QuickBooks migration requires 'payload', 'payload_json', or non-empty 'files'",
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
        // Sync persisted COA & journals into the tenant's Books vault so /finance/* queries see them immediately.
        let _ = open_synced_books_workspace(&state, &tenant, &db, &company)?;
        state.publish_tenant_event(
            &tenant,
            json!({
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

    enforce_tenant_write(
        &principal,
        &company,
        Some(&plant_id),
        Permission::ManageMasterData,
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
}

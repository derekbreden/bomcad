use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bomcad_compliance::xml_util::{schemas_dir, validate_xsd};
use bomcad_compliance::{
    AcuseCancelacion, DeEuCompliancePack, FrFacturXPack, ItFatturaPaPack, MockPacTransport,
    MxCfdiPack, NexusConfig, UsSalesTaxPack, UsSalesTaxReturn, validate_fec_export,
};
use bomcad_compliance_global::{BrNfePack, InGstPack};
use bomcad_docs_pdf::extract_embedded_xml;
use bomcad_configurator::{
    Characteristic, CharacteristicValue, ConfigurationInput, ConfiguratorError,
    ConfiguredQuoteEngine, ConstraintViolation, ExplodedBom, FitCheckResult, GeometryViolation,
    ParametricGeometryBuilder, ProductModel, QuotePricing, QuoteStatus, SolvedConfiguration,
    soda_dispenser_family, soda_dispenser_model, volttrack_family, volttrack_model,
};
use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpError, ErpResult, EventFilter,
    EventStore, Money, PartId, PlantId, ValidationReport,
};
use bomcad_eto::earned_value;
use bomcad_finance::FinanceEngine;
use bomcad_ledger::StockLedger;
use bomcad_mrp::{
    ApsSchedule, DemandSource, IndependentDemand, MrpDiff, MrpOutput, WhatIfScenario, run_mrp,
};
use bomcad_ops::Routing;
use bomcad_procure::{HsmReconciliationReport, reconcile_homesodamachine};
use bomcad_sales::{AtpQuery, PromiseResult, evaluate_atp_ctp};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};

use crate::state::AppState;
use crate::workspace::{ErpStateSnapshot, FiscalYearSummary, detect_hsm_root};

/// Flexible decimal parser accepting JSON numbers or strings (e.g. `5`, `5.5`, or `"5"`).
pub fn deserialize_decimal_flex<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    decimal_from_json(&val).map_err(serde::de::Error::custom)
}

pub fn deserialize_opt_decimal_flex<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    match opt {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(v) => decimal_from_json(&v)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

pub fn decimal_from_json(val: &serde_json::Value) -> Result<Decimal, String> {
    match val {
        serde_json::Value::Number(n) => {
            Decimal::from_str(&n.to_string()).map_err(|e| format!("invalid decimal number: {e}"))
        }
        serde_json::Value::String(s) => {
            Decimal::from_str(s.trim()).map_err(|e| format!("invalid decimal string '{s}': {e}"))
        }
        other => Err(format!("expected number or numeric string, got {other}")),
    }
}

// ============================================================================
// 1. Live Executive Overview
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityStockOverview {
    pub company: CompanyCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_stock_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_wip_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_inventory_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_inventory_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub variance: Decimal,
    pub is_reconciled: bool,
    pub active_positions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationOverview {
    pub reporting_currency: Currency,
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub external_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cta_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_revenue_eliminated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_arap_eliminated: Decimal,
    pub eliminations_count: usize,
    pub unmatched_intercompany_count: usize,
    pub is_balanced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpOverview {
    pub planning_date: NaiveDate,
    pub planned_orders_count: usize,
    pub open_exceptions_count: usize,
    pub shortage_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_planned_spend: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceOverview {
    pub passed: usize,
    pub total: usize,
    pub pass_rate_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HsmOverview {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_clean: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts_total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_spend: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events_ingested: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewPayload {
    pub workspace_name: String,
    pub workspace_path: String,
    pub mode: String,
    pub fiscal_year: i32,
    pub total_events: usize,
    pub companies: Vec<bomcad_erp_core::CompanyProfile>,
    pub plants: Vec<bomcad_erp_core::PlantProfile>,
    pub stock_valuation: Vec<EntityStockOverview>,
    pub all_stock_reconciled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consolidation: Option<ConsolidationOverview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp: Option<MrpOverview>,
    pub eto_projects_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub eto_total_contract_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub eto_total_earned_value: Decimal,
    pub ecos_count: usize,
    pub work_orders_count: usize,
    pub purchase_orders_count: usize,
    pub sales_orders_count: usize,
    pub field_assets_count: usize,
    pub sap_anomalies_count: usize,
    pub sap_rescue_plans_count: usize,
    pub compliance: ComplianceOverview,
    pub homesodamachine: HsmOverview,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_year_summary: Option<FiscalYearSummary>,
}

/// Computes live executive KPIs directly from `EventStore` + workspace operational snapshot.
pub fn compute_overview(state: &AppState) -> ErpResult<OverviewPayload> {
    let store = state.store();
    let snap = &state.inner.snapshot;
    let all_events = store.query(&EventFilter::default())?;
    let total_events = all_events.len();
    let companies = snap.known_companies(&*store);

    // Live StockLedger replay per company
    let mut stock_valuation = Vec::new();
    let mut all_stock_reconciled = true;
    for co in &companies {
        let ledger = StockLedger::project(&*store, co)?;
        let recon = ledger.reconcile();
        if !recon.is_reconciled {
            all_stock_reconciled = false;
        }
        stock_valuation.push(EntityStockOverview {
            company: co.clone(),
            total_stock_value: recon.subledger_stock_value,
            total_wip_value: recon.subledger_wip_value,
            total_inventory_value: recon.subledger_total_value,
            gl_inventory_total: recon.gl_inventory_total,
            variance: recon.difference,
            is_reconciled: recon.is_reconciled,
            active_positions: ledger.non_zero_positions().count(),
        });
    }

    // Live multi-entity consolidation if journal events exist
    let (from, to) = snap.fiscal_year_range();
    let reporting_ccy = snap.reporting_currency();
    let fx_table = snap.fx_table();
    let consolidation = if !companies.is_empty() {
        let engine = FinanceEngine::new("bomcad-server");
        match engine.consolidate_group(&*store, &companies, reporting_ccy, &fx_table, from, to) {
            Ok(rep) => Some(ConsolidationOverview {
                reporting_currency: rep.reporting_currency,
                from: rep.from,
                to: rep.to,
                external_revenue: rep.income_statement.statement.external_revenue,
                total_revenue: rep.income_statement.statement.total_revenue,
                net_income: rep.income_statement.statement.net_income,
                total_assets: rep.balance_sheet.total_assets,
                total_liabilities: rep.balance_sheet.total_liabilities,
                total_equity: rep.balance_sheet.total_equity,
                cta_total: rep.balance_sheet.cta_total,
                intercompany_revenue_eliminated: rep
                    .income_statement
                    .intercompany_revenue_eliminated,
                intercompany_arap_eliminated: rep.balance_sheet.intercompany_arap_eliminated,
                eliminations_count: rep.eliminations.len(),
                unmatched_intercompany_count: rep.unmatched_intercompany.len(),
                is_balanced: rep.balance_sheet.is_balanced,
            }),
            Err(_) => None,
        }
    } else {
        None
    };

    // Live MRP summary
    let mrp = snap.mrp_input.as_ref().and_then(|input| {
        run_mrp(input).ok().map(|out| {
            let shortage_count = out
                .exceptions
                .iter()
                .filter(|e| {
                    matches!(
                        e.kind,
                        bomcad_mrp::MrpExceptionKind::Shortage
                            | bomcad_mrp::MrpExceptionKind::PastDue
                    )
                })
                .count();
            MrpOverview {
                planning_date: out.planning_date,
                planned_orders_count: out.planned_orders.len(),
                open_exceptions_count: out.exceptions.len(),
                shortage_count,
                total_planned_spend: out.total_planned_spend,
            }
        })
    });

    // Live ETO Earned Value
    let mut eto_total_contract_value = Decimal::ZERO;
    let mut eto_total_earned_value = Decimal::ZERO;
    for proj in &snap.eto_projects {
        let ev = earned_value(proj, to);
        eto_total_contract_value += ev.contract_value;
        eto_total_earned_value += ev.earned_value;
    }

    // Live compliance counts
    let comp_recs = state
        .inner
        .compliance_records
        .read()
        .map_err(|e| ErpError::Storage(e.to_string()))?;
    let comp_total = comp_recs.len();
    let comp_passed = comp_recs.iter().filter(|r| r.valid).count();
    let pass_rate_pct = if comp_total == 0 {
        100.0
    } else {
        ((comp_passed as f64) / (comp_total as f64)) * 100.0
    };

    let (sap_anomalies_count, sap_rescue_plans_count) = snap.sap_audit_counts();

    let field_assets_count = state
        .inner
        .field_assets
        .read()
        .map_err(|e| ErpError::Storage(e.to_string()))?
        .len();

    // HSM availability & cached summary (never triggers heavy 2.5MB re-parse unless already cached
    // or explicitly requested via /api/procure/homesodamachine; if hsm_reconciliation_opt was saved
    // in erp_state.json, report that too).
    let hsm_path = detect_hsm_root(&state.inner.workspace, state.inner.hsm_path_override.as_deref());
    let cached_hsm = state
        .inner
        .hsm_cache
        .read()
        .ok()
        .and_then(|g| g.clone())
        .or_else(|| {
            snap.hsm_reconciliation_opt
                .as_ref()
                .and_then(|v| serde_json::from_value::<HsmReconciliationReport>(v.clone()).ok())
        });
    let homesodamachine = match (hsm_path, cached_hsm) {
        (Some(p), Some(rep)) => HsmOverview {
            available: true,
            path: Some(p.display().to_string()),
            is_clean: Some(rep.is_clean()),
            parts_total: Some(rep.parts_total),
            purchase_spend: Some(rep.purchase_spend_computed),
            events_ingested: Some(rep.events_ingested),
        },
        (Some(p), None) => HsmOverview {
            available: true,
            path: Some(p.display().to_string()),
            is_clean: None,
            parts_total: None,
            purchase_spend: None,
            events_ingested: None,
        },
        (None, Some(rep)) => HsmOverview {
            available: true,
            path: Some(rep.hsm_root.clone()),
            is_clean: Some(rep.is_clean()),
            parts_total: Some(rep.parts_total),
            purchase_spend: Some(rep.purchase_spend_computed),
            events_ingested: Some(rep.events_ingested),
        },
        (None, None) => HsmOverview {
            available: false,
            path: None,
            is_clean: None,
            parts_total: None,
            purchase_spend: None,
            events_ingested: None,
        },
    };

    Ok(OverviewPayload {
        workspace_name: snap.workspace_name.clone(),
        workspace_path: state.inner.workspace.display().to_string(),
        mode: state.mode().as_str().to_string(),
        fiscal_year: snap.fiscal_year,
        total_events,
        companies: snap.companies.clone(),
        plants: snap.plants.clone(),
        stock_valuation,
        all_stock_reconciled,
        consolidation,
        mrp,
        eto_projects_count: snap.eto_projects.len(),
        eto_total_contract_value,
        eto_total_earned_value,
        ecos_count: snap.ecos.len(),
        work_orders_count: snap.work_orders.len(),
        purchase_orders_count: snap.purchase_orders.len(),
        sales_orders_count: snap.sales_orders.len(),
        field_assets_count,
        sap_anomalies_count,
        sap_rescue_plans_count,
        compliance: ComplianceOverview {
            passed: comp_passed,
            total: comp_total,
            pass_rate_pct,
        },
        homesodamachine,
        fiscal_year_summary: snap.fiscal_year_summary.clone(),
    })
}

// ============================================================================
// 2. Live 3D Geometry-Coupled Variant Configurator (CPQ)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfiguratorFamilyInfo {
    pub family_id: String,
    pub name: String,
    pub description: String,
    pub revision: String,
    pub plant: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_price: Decimal,
    pub characteristics: Vec<bomcad_configurator::CharacteristicDef>,
    pub rules: Vec<bomcad_configurator::ConstraintRule>,
    pub super_bom_items: usize,
    pub super_routing_ops: usize,
}

/// Lists the live product families backed by `bomcad-configurator` (`VT-MCR`, `HSM-CFG`).
pub fn list_configurator_families() -> Vec<ConfiguratorFamilyInfo> {
    [volttrack_model(), soda_dispenser_model()]
        .into_iter()
        .map(|m| ConfiguratorFamilyInfo {
            family_id: m.family_code,
            name: m.name,
            description: m.description,
            revision: m.revision.to_string(),
            plant: m.plant.to_string(),
            currency: m.pricing.currency,
            base_price: m.pricing.base_price,
            characteristics: m.characteristics,
            rules: m.rules,
            super_bom_items: m.super_bom.len(),
            super_routing_ops: m.super_routing.len(),
        })
        .collect()
}

pub fn resolve_family(
    family_id: &str,
) -> ErpResult<(ProductModel, Box<dyn ParametricGeometryBuilder>)> {
    match family_id.trim().to_ascii_uppercase().as_str() {
        "VT-MCR" | "VOLTTRACK" => {
            let (m, b) = volttrack_family();
            Ok((m, Box::new(b)))
        }
        "HSM-CFG" | "SODA" | "SODA-DISPENSER" => {
            let (m, b) = soda_dispenser_family();
            Ok((m, Box::new(b)))
        }
        other => Err(ErpError::NotFound(format!(
            "unknown product family '{other}'; available families: VT-MCR, HSM-CFG"
        ))),
    }
}

/// Converts a JSON `selections` map into a typed [`ConfigurationInput`] guided by `model`.
pub fn parse_configuration_selections(
    model: &ProductModel,
    selections: &BTreeMap<String, serde_json::Value>,
) -> ErpResult<ConfigurationInput> {
    let mut input = ConfigurationInput::new();
    for (key, raw) in selections {
        // Accept already-tagged CharacteristicValue JSON (`{"kind":"enum","value":"IEC132"}`)
        if let Ok(tagged) = serde_json::from_value::<CharacteristicValue>(raw.clone()) {
            input.set(key.clone(), tagged);
            continue;
        }
        let def = model.characteristic(key);
        let parsed = match (def.map(|d| &d.characteristic), raw) {
            (Some(Characteristic::IntRange { .. }), serde_json::Value::Number(n)) => {
                let i = n
                    .as_i64()
                    .or_else(|| n.as_f64().map(|f| f.round() as i64))
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "characteristic '{key}' expects integer, got {n}"
                        ))
                    })?;
                CharacteristicValue::Int(i)
            }
            (Some(Characteristic::IntRange { .. }), serde_json::Value::String(s)) => {
                let i = s.trim().parse::<i64>().map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects integer, got '{s}'"
                    ))
                })?;
                CharacteristicValue::Int(i)
            }
            (Some(Characteristic::DecimalRange { .. }), serde_json::Value::Number(n)) => {
                let d = Decimal::from_str(&n.to_string()).map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects decimal, got {n}"
                    ))
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Some(Characteristic::DecimalRange { .. }), serde_json::Value::String(s)) => {
                let d = Decimal::from_str(s.trim()).map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects decimal, got '{s}'"
                    ))
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Some(Characteristic::Bool), serde_json::Value::Bool(b)) => {
                CharacteristicValue::Bool(*b)
            }
            (Some(Characteristic::Bool), serde_json::Value::String(s)) => match s
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "true" | "1" | "yes" => CharacteristicValue::Bool(true),
                "false" | "0" | "no" => CharacteristicValue::Bool(false),
                _ => {
                    return Err(ErpError::Validation(format!(
                        "characteristic '{key}' expects boolean, got '{s}'"
                    )));
                }
            },
            (Some(Characteristic::Enum(_)), serde_json::Value::String(s)) => {
                CharacteristicValue::Enum(s.clone())
            }
            (_, serde_json::Value::Bool(b)) => CharacteristicValue::Bool(*b),
            (_, serde_json::Value::Number(n)) => {
                if let Some(i) = n.as_i64() {
                    CharacteristicValue::Int(i)
                } else {
                    let d = Decimal::from_str(&n.to_string()).map_err(|_| {
                        ErpError::Validation(format!("invalid numeric value for '{key}': {n}"))
                    })?;
                    CharacteristicValue::Decimal(d)
                }
            }
            (_, serde_json::Value::String(s)) => CharacteristicValue::Enum(s.clone()),
            (_, other) => {
                return Err(ErpError::Validation(format!(
                    "unsupported selection value for '{key}': {other}"
                )));
            }
        };
        input.set(key.clone(), parsed);
    }
    Ok(input)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpqConfigureResponse {
    pub status: String,
    pub family_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triangle_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<SolvedConfiguration>,
    pub fit_results: Vec<FitCheckResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom: Option<ExplodedBom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<QuotePricing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_cost: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selling_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub margin_pct: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_days: Option<u32>,
    pub violations: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub geometry_violations: Vec<GeometryViolation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraint_violations: Vec<ConstraintViolation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Runs LIVE constraint solving, Super-BOM / Super-Routing explosion, parametric 3D mesh generation,
/// and REAL `bomcad-fit` clearance verification. Writes `.mesh` to `mesh_dir` (or `explicit_mesh_out`).
pub fn run_cpq_configure(
    family_id: &str,
    selections: &BTreeMap<String, serde_json::Value>,
    mesh_cache_dir: Option<&Path>,
    explicit_mesh_out: Option<&Path>,
) -> ErpResult<CpqConfigureResponse> {
    let (model, builder) = resolve_family(family_id)?;
    let input = parse_configuration_selections(&model, selections)?;
    let engine = ConfiguredQuoteEngine::new();

    match engine.configure_and_verify(&model, builder.as_ref(), &input) {
        Ok(quote) => {
            let status_str = match quote.status {
                QuoteStatus::Verified => "verified",
                QuoteStatus::BlockedByGeometry => "blocked_by_geometry",
            };

            let (mesh_url, mesh_path) = if let Some(out_path) = explicit_mesh_out {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                quote
                    .write_mesh_file(out_path)
                    .map_err(|e| ErpError::Storage(e.to_string()))?;
                let fname = out_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("configured.mesh");
                (
                    Some(format!("/cad/{fname}")),
                    Some(out_path.display().to_string()),
                )
            } else if let Some(cache_dir) = mesh_cache_dir {
                std::fs::create_dir_all(cache_dir)?;
                let slug = model.family_code.to_ascii_lowercase().replace('-', "_");
                let fname = format!("cpq-{slug}-{}.mesh", quote.quote_id);
                let out_path = cache_dir.join(&fname);
                quote
                    .write_mesh_file(&out_path)
                    .map_err(|e| ErpError::Storage(e.to_string()))?;
                (
                    Some(format!("/cad/{fname}")),
                    Some(out_path.display().to_string()),
                )
            } else {
                (None, None)
            };

            let violations_json: Vec<serde_json::Value> = quote
                .violations
                .iter()
                .filter_map(|v| serde_json::to_value(v).ok())
                .collect();

            Ok(CpqConfigureResponse {
                status: status_str.to_string(),
                family_id: quote.family_code,
                quote_id: Some(quote.quote_id.to_string()),
                mesh_url,
                mesh_path,
                solid_count: Some(quote.scene.solids.len()),
                triangle_count: Some(quote.scene.triangle_count()),
                configuration: Some(quote.configuration),
                fit_results: quote.fit_results,
                bom: Some(quote.manufacturing.bom),
                routing: Some(quote.manufacturing.routing),
                unit_cost: Some(quote.manufacturing.pricing.total_cost),
                selling_price: Some(quote.manufacturing.pricing.list_price),
                margin_pct: Some(quote.manufacturing.pricing.margin_percent),
                pricing: Some(quote.manufacturing.pricing),
                lead_days: Some(quote.manufacturing.total_lead_days),
                violations: violations_json,
                geometry_violations: quote.violations,
                constraint_violations: Vec::new(),
                error: None,
            })
        }
        Err(ConfiguratorError::ConstraintConflict(conflicts)) => {
            let violations_json: Vec<serde_json::Value> = conflicts
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            Ok(CpqConfigureResponse {
                status: "invalid_constraints".to_string(),
                family_id: model.family_code,
                quote_id: None,
                mesh_url: None,
                mesh_path: None,
                solid_count: None,
                triangle_count: None,
                configuration: None,
                fit_results: Vec::new(),
                bom: None,
                routing: None,
                pricing: None,
                unit_cost: None,
                selling_price: None,
                margin_pct: None,
                lead_days: None,
                violations: violations_json,
                geometry_violations: Vec::new(),
                constraint_violations: conflicts,
                error: Some("Declarative configuration rules rejected this combination.".into()),
            })
        }
        Err(
            err @ (ConfiguratorError::DomainViolation { .. }
            | ConfiguratorError::IncompleteConfiguration(_)
            | ConfiguratorError::UnknownCharacteristic(_, _)),
        ) => {
            let msg = err.to_string();
            Ok(CpqConfigureResponse {
                status: "invalid_constraints".to_string(),
                family_id: model.family_code,
                quote_id: None,
                mesh_url: None,
                mesh_path: None,
                solid_count: None,
                triangle_count: None,
                configuration: None,
                fit_results: Vec::new(),
                bom: None,
                routing: None,
                pricing: None,
                unit_cost: None,
                selling_price: None,
                margin_pct: None,
                lead_days: None,
                violations: vec![serde_json::json!({ "rule_id": "DOMAIN", "explanation": msg })],
                geometry_violations: Vec::new(),
                constraint_violations: Vec::new(),
                error: Some(msg),
            })
        }
        Err(other) => Err(ErpError::Validation(other.to_string())),
    }
}

// ============================================================================
// 3. Live MRP What-If Simulation
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct WhatIfRequest {
    #[serde(default = "default_scenario_name")]
    pub scenario_name: String,
    #[serde(default)]
    pub rush_part_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub rush_qty: Option<Decimal>,
    #[serde(default)]
    pub rush_due_date: Option<NaiveDate>,
    #[serde(default)]
    pub rush_plant: Option<String>,
    #[serde(default)]
    pub lead_time_part_id: Option<String>,
    #[serde(default)]
    pub lead_time_delta_days: Option<u32>,
    #[serde(default)]
    pub outage_work_center: Option<String>,
    #[serde(default)]
    pub outage_start_date: Option<NaiveDate>,
    #[serde(default)]
    pub outage_end_date: Option<NaiveDate>,
    #[serde(default)]
    pub outage_capacity_minutes: Option<u32>,
}

fn default_scenario_name() -> String {
    "What-If Simulation".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatIfResponse {
    pub scenario_name: String,
    pub diff: MrpDiff,
    pub baseline_mrp: MrpOutput,
    pub scenario_mrp: MrpOutput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_aps: Option<ApsSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_aps: Option<ApsSchedule>,
    pub forked_event_count: usize,
}

/// Executes a live branchable [`WhatIfScenario`] using `run_with_store_fork` so the production
/// [`EventStore`] is never mutated.
pub fn run_what_if(
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
    req: &WhatIfRequest,
) -> ErpResult<WhatIfResponse> {
    let baseline_mrp = snapshot.mrp_input.clone().ok_or_else(|| {
        ErpError::NotFound(
            "workspace has no mrp_input snapshot configured for What-If simulation".into(),
        )
    })?;

    let mut scenario = WhatIfScenario::new(&req.scenario_name, baseline_mrp.clone());
    if let Some(aps) = snapshot.build_aps_config(None) {
        scenario = scenario.with_aps(aps);
    }

    if let (Some(part_id), Some(qty)) = (&req.rush_part_id, req.rush_qty) {
        if qty > Decimal::ZERO {
            let plant = req
                .rush_plant
                .as_deref()
                .map(PlantId::new)
                .or_else(|| {
                    baseline_mrp
                        .parts
                        .iter()
                        .find(|p| p.part_id.as_str() == part_id)
                        .map(|p| p.plant.clone())
                })
                .or_else(|| snapshot.plants.first().map(|p| p.id.clone()))
                .unwrap_or_else(|| PlantId::new("US-01"));
            let due_date = req
                .rush_due_date
                .unwrap_or_else(|| baseline_mrp.planning_date + Duration::days(10));
            scenario = scenario.add_rush_order(IndependentDemand {
                id: format!("WHATIF-RUSH-{}", part_id),
                part_id: PartId::new(part_id.clone()),
                plant,
                source: DemandSource::SalesOrder,
                due_date,
                qty,
            });
        }
    }

    if let Some(delta_days) = req.lead_time_delta_days {
        if delta_days > 0 {
            if let Some(lt_part) = &req.lead_time_part_id {
                scenario = scenario.spike_lead_time(lt_part.clone(), delta_days);
            } else {
                // Apply to all Buy parts (or rush_part_id if no Buy parts exist)
                let buy_parts: Vec<PartId> = baseline_mrp
                    .parts
                    .iter()
                    .filter(|p| matches!(p.make_or_buy, bomcad_mrp::MakeOrBuy::Buy))
                    .map(|p| p.part_id.clone())
                    .collect();
                if buy_parts.is_empty() {
                    if let Some(rp) = &req.rush_part_id {
                        scenario = scenario.spike_lead_time(rp.clone(), delta_days);
                    }
                } else {
                    for bp in buy_parts {
                        scenario = scenario.spike_lead_time(bp, delta_days);
                    }
                }
            }
        }
    }

    if let Some(wc_id) = &req.outage_work_center {
        let start = req
            .outage_start_date
            .unwrap_or_else(|| baseline_mrp.planning_date + Duration::days(1));
        let end = req
            .outage_end_date
            .unwrap_or_else(|| start + Duration::days(4));
        let cap = req.outage_capacity_minutes.unwrap_or(0);
        scenario = scenario.add_work_center_outage(wc_id.clone(), start, end, cap);
    }

    let result = scenario.run_with_store_fork(store)?;
    let forked_event_count = result
        .forked_store
        .as_ref()
        .and_then(|s| s.query(&EventFilter::default()).ok())
        .map(|v| v.len())
        .unwrap_or(0);

    Ok(WhatIfResponse {
        scenario_name: result.scenario_name,
        diff: result.diff,
        baseline_mrp: result.baseline_mrp,
        scenario_mrp: result.scenario_mrp,
        baseline_aps: result.baseline_aps,
        scenario_aps: result.scenario_aps,
        forked_event_count,
    })
}

// ============================================================================
// 4. Live Multi-Plant ATP / CTP
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct AtpRequest {
    pub requesting_plant: String,
    #[serde(default)]
    pub requesting_company: Option<String>,
    pub part_id: String,
    #[serde(alias = "qty", deserialize_with = "deserialize_decimal_flex")]
    pub quantity: Decimal,
    #[serde(alias = "requested_delivery_date")]
    pub requested_date: NaiveDate,
    #[serde(default)]
    pub request_date: Option<NaiveDate>,
    #[serde(default = "default_true")]
    pub allow_split: bool,
    #[serde(default = "default_true")]
    pub allow_ctp: bool,
}

fn default_true() -> bool {
    true
}

/// Evaluates LIVE multi-plant ATP/CTP across every company/plant ledger and transfer lane.
pub fn run_multi_plant_atp(
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
    req: &AtpRequest,
) -> ErpResult<PromiseResult> {
    let network = snapshot
        .build_global_atp_network(store)
        .map_err(|e| ErpError::Storage(e.to_string()))?;

    let plant_id = PlantId::new(req.requesting_plant.clone());
    let company = req
        .requesting_company
        .as_deref()
        .map(CompanyCode::new)
        .or_else(|| snapshot.company_for_plant(&plant_id))
        .unwrap_or_else(|| snapshot.default_company(store));

    let request_date = req
        .request_date
        .or_else(|| snapshot.mrp_input.as_ref().map(|m| m.planning_date))
        .unwrap_or_else(|| Utc::now().date_naive());

    let query = AtpQuery {
        request_id: format!("ATP-{}-{}", req.requesting_plant, req.part_id),
        part_id: PartId::new(req.part_id.clone()),
        requesting_company: company,
        requesting_plant: plant_id,
        qty: req.quantity,
        request_date,
        requested_delivery_date: req.requested_date,
        allow_split: req.allow_split,
        allow_ctp: req.allow_ctp,
    };

    evaluate_atp_ctp(&network, &query)
}

// ============================================================================
// 5. Live 7-Country Compliance Artifact Validation (`xmllint` / `jsonschema` / OpenSSL)
// ============================================================================

/// Runs LIVE offline 7-country statutory validation (`US`, `DE`, `MX` + `Pagos 2.0`/Cancel,
/// `FR` Factur-X/FEC/PDF-A-3b, `IT` FatturaPA, `BR` NF-e 4.00, `IN` GST e-Invoice v1.1)
/// on raw compliance artifact bytes.
pub fn validate_compliance_bytes(
    jurisdiction: &str,
    format: &str,
    filename: &str,
    bytes: &[u8],
) -> ErpResult<ValidationReport> {
    validate_compliance_bytes_with_hint(jurisdiction, format, filename, None, bytes)
}

/// Variant of [`validate_compliance_bytes`] accepting an optional canonical `invoice_id_or_fec_name`
/// (e.g. DGFiP `<SIREN>FEC<YYYYMMDD>.txt` stored in `ComplianceRecord.invoice_id`).
pub fn validate_compliance_bytes_with_hint(
    jurisdiction: &str,
    format: &str,
    filename: &str,
    invoice_id_hint: Option<&str>,
    bytes: &[u8],
) -> ErpResult<ValidationReport> {
    let jur = jurisdiction.trim().to_ascii_uppercase();
    let cleaned_format = format.trim().trim_matches('"');
    let fmt = cleaned_format.to_ascii_lowercase();
    let fname_lower = filename.to_ascii_lowercase();
    let text_preview = std::str::from_utf8(bytes).unwrap_or("");

    // 1. Brazil SEFAZ NF-e 4.00 (`<nfeProc>` / `<NFe>`): xmllint SEFAZ XSD + Chave mod-11 + OpenSSL XMLDSig
    if jur == "BR"
        || jur.starts_with("BR-")
        || fmt.contains("nfe")
        || fname_lower.starts_with("br-")
        || fname_lower.contains("nfe")
        || text_preview.contains("<nfeProc")
        || text_preview.contains("<NFe")
    {
        let pack = BrNfePack::new();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                "br-nfe-4.00-xml".to_string()
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/xml".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 2. India NIC GST e-Invoice v1.1 JSON (JSON Schema + GSTIN mod-36 + SHA-256 IRN + OpenSSL RS256 JWT)
    if jur == "IN"
        || jur.starts_with("IN-")
        || fmt.contains("gst")
        || fmt.contains("nic")
        || fname_lower.starts_with("in-")
        || fname_lower.contains("gst-einvoice")
    {
        let pack = InGstPack::new();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                "in-gst-einvoice-v1.1-json".to_string()
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/json".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 3. France: Hybrid PDF/A-3b Factur-X, Factur-X EN 16931 CII XML, and 18-column DGFiP FEC TXT
    if jur == "FR"
        || jur.starts_with("FR-")
        || fmt.contains("factur")
        || fmt.contains("cii")
        || fmt.contains("fec")
        || fname_lower.starts_with("fr-")
        || fname_lower.contains("facturx")
        || fname_lower.contains("factur-x")
        || text_preview.contains("CrossIndustryInvoice")
    {
        // Hybrid PDF/A-3b: extract embedded `factur-x.xml` and validate against D16B + Factur-X XSD!
        if bytes.starts_with(b"%PDF-") || fname_lower.ends_with(".pdf") {
            let (xml_name, xml_bytes) = extract_embedded_xml(bytes).map_err(|e| {
                ErpError::Validation(format!(
                    "failed extracting embedded Factur-X XML from PDF/A-3b '{filename}': {e}"
                ))
            })?;
            let pack = FrFacturXPack::default();
            let artifact = ComplianceArtifact {
                format: "factur-x-en16931-cii-xml".to_string(),
                filename: xml_name,
                mime_type: "application/xml".to_string(),
                content: xml_bytes,
                fiscal_uuid: None,
                digital_signature: None,
                validation: None,
            };
            let mut rep = pack.validate_artifact(&artifact)?;
            rep.validator = format!("pdfa3b-extract+{}", rep.validator);
            return Ok(rep);
        }

        // DGFiP 18-column FEC text export
        if fmt.contains("fec") || fname_lower.contains("fec") || fname_lower.ends_with(".txt") {
            let content = std::str::from_utf8(bytes)
                .map_err(|e| ErpError::Validation(format!("FR FEC file is not valid UTF-8: {e}")))?;
            let base = Path::new(filename)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(filename);
            let fec_name = if base.contains("FEC") && base.len() >= 24 {
                base
            } else if let Some(hint) = invoice_id_hint {
                if hint.contains("FEC") { hint } else { base }
            } else {
                base
            };
            return Ok(validate_fec_export(fec_name, content));
        }

        let pack = FrFacturXPack::default();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                "factur-x-en16931-cii-xml".to_string()
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/xml".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 4. Italy Agenzia delle Entrate / SDI FatturaPA v1.2.2 XML
    if jur == "IT"
        || jur.starts_with("IT-")
        || fmt.contains("fatturapa")
        || fmt.contains("fpr12")
        || fmt.contains("fpa12")
        || fname_lower.starts_with("it-")
        || fname_lower.contains("fatturapa")
        || text_preview.contains("FatturaElettronica")
    {
        let pack = ItFatturaPaPack::default();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                "it-fatturapa-v1.2.2-fpr12".to_string()
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/xml".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 5. Mexico SAT CFDI 4.0 + Complemento de Pago 2.0 + CancelaCFD + PAC AcuseCancelacion
    if jur == "MX"
        || jur.starts_with("MX-")
        || fmt.contains("cfdi")
        || fmt.contains("pagos")
        || fmt.contains("cancel")
        || fname_lower.contains("cfdi")
        || fname_lower.contains("pagos")
        || fname_lower.starts_with("mx-")
        || text_preview.contains("cfdi:Comprobante")
        || text_preview.contains("<Cancelacion")
        || text_preview.contains("<Acuse")
    {
        // SAT PAC <Acuse> cancellation acknowledgment (W3C XMLDSig XSD + OpenSSL RSA-SHA256 signature)
        if (fmt.contains("acuse") || text_preview.contains("<Acuse"))
            && !text_preview.contains("<Cancelacion")
            && !text_preview.contains("cfdi:Comprobante")
        {
            return validate_mx_acuse_cancelacion_xml(text_preview);
        }

        let pack = MxCfdiPack::new();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                "cfdi-4.0".to_string()
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/xml".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 6. Germany / EU GoBD/GDPdU + XRechnung 3.0 + Peppol BIS 3.0 UBL 2.1
    if fmt.contains("gobd") || fmt.contains("gdpdu") || fname_lower.ends_with("index.xml") {
        let pack = DeEuCompliancePack::default();
        return pack.validate_gobd_index_xml(bytes);
    }

    if jur == "DE"
        || jur.starts_with("DE-")
        || jur == "EU"
        || fmt.contains("xrechnung")
        || fmt.contains("peppol")
        || fmt.contains("ubl")
        || fname_lower.ends_with(".xml")
    {
        let pack = DeEuCompliancePack::default();
        let artifact = ComplianceArtifact {
            format: if cleaned_format.is_empty() {
                if fname_lower.contains("peppol") {
                    "peppol-bis-3.0-ubl-2.1".to_string()
                } else {
                    "xrechnung-3.0-ubl-2.1".to_string()
                }
            } else {
                cleaned_format.to_string()
            },
            filename: filename.to_string(),
            mime_type: "application/xml".to_string(),
            content: bytes.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        };
        return pack.validate_artifact(&artifact);
    }

    // 7. United States Sales Tax JSON (period return or single invoice artifact)
    if let Ok(ret) = serde_json::from_slice::<UsSalesTaxReturn>(bytes) {
        let mut errors = Vec::new();
        if ret.currency != Currency::USD {
            errors.push(format!("expected USD currency, got {}", ret.currency));
        }
        let line_tax_sum: Decimal = ret.lines.iter().map(|l| l.total_tax_due).sum();
        if line_tax_sum != ret.total_tax_due {
            errors.push(format!(
                "jurisdiction tax sum {line_tax_sum} != total_tax_due {}",
                ret.total_tax_due
            ));
        }
        return Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: "us-sales-tax-return-v1".to_string(),
            errors,
            warnings: Vec::new(),
        });
    }

    let pack = UsSalesTaxPack::with_default_rates(NexusConfig::new());
    let us_format = if cleaned_format.is_empty() || fmt == "us-sales-tax-json" {
        "us-sales-tax-json-v1".to_string()
    } else {
        cleaned_format.to_string()
    };
    let artifact = ComplianceArtifact {
        format: us_format,
        filename: filename.to_string(),
        mime_type: "application/json".to_string(),
        content: bytes.to_vec(),
        fiscal_uuid: None,
        digital_signature: None,
        validation: None,
    };
    pack.validate_artifact(&artifact)
}

fn validate_mx_acuse_cancelacion_xml(xml: &str) -> ErpResult<ValidationReport> {
    let mut errors = Vec::new();
    if !xml.contains("<Acuse") || !xml.contains("</Acuse>") {
        errors.push("[SAT-Acuse] missing <Acuse> root element".into());
    }
    if !xml.contains("<Folios>") || !xml.contains("<EstatusUUID>") {
        errors.push("[SAT-Acuse] missing <Folios>/<EstatusUUID> cancellation status".into());
    }

    // Validate embedded <ds:Signature> block against official vendored W3C xmldsig-core-schema.xsd
    if let Some(start) = xml.find("<ds:Signature") {
        let close = "</ds:Signature>";
        if let Some(rel_end) = xml[start..].find(close) {
            let sig_slice = &xml[start..start + rel_end + close.len()];
            let sig_doc = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{sig_slice}\n");
            let it_dir = schemas_dir().join("it");
            let xsd_outcome = validate_xsd(
                sig_doc.as_bytes(),
                &it_dir.join("xmldsig-core-schema.xsd"),
                &it_dir.join("catalog.xml"),
            )?;
            if !xsd_outcome.valid {
                for e in xsd_outcome.errors {
                    errors.push(format!("[XMLDSig-XSD] {e}"));
                }
            }
        } else {
            errors.push("[XMLDSig] unterminated </ds:Signature> element".into());
        }
    } else {
        errors.push("[XMLDSig] missing <ds:Signature> element in <Acuse>".into());
    }

    // Cryptographically verify enveloped SHA-256 digest & OpenSSL RSA-SHA256 PAC signature
    let pac = MockPacTransport::new();
    let probe = AcuseCancelacion {
        rfc_emisor: String::new(),
        fecha: String::new(),
        folios: Vec::new(),
        xml: xml.to_string(),
        digital_signature: String::new(),
    };
    match pac.verify_acuse_signature(&probe) {
        Ok(true) => {}
        Ok(false) => errors.push(
            "[XMLDSig] OpenSSL RSA-SHA256 signature verification failed on SAT <Acuse>".into(),
        ),
        Err(e) => errors.push(format!("[XMLDSig] verification error: {e}")),
    }

    Ok(ValidationReport {
        valid: errors.is_empty(),
        validator: "xmllint-xsd:xmldsig-core-schema.xsd+sat-acuse-cancelacion+openssl-rsa-sha256"
            .into(),
        errors,
        warnings: Vec::new(),
    })
}

// ============================================================================
// 6. Live Read-Only `homesodamachine` Reconciliation
// ============================================================================

/// Runs LIVE read-only [`reconcile_homesodamachine`] against `hsm_path` using an isolated
/// temporary event store directory so `hsm_path` is NEVER modified.
pub fn run_hsm_reconciliation(hsm_path: &Path) -> ErpResult<HsmReconciliationReport> {
    let temp = tempfile::tempdir().map_err(ErpError::Io)?;
    let store_dir = temp.path().join("hsm-store");
    reconcile_homesodamachine(hsm_path, &store_dir)
}

/// Safely resolves a single-segment or relative path inside `base_dir` rejecting path traversal.
pub fn safe_join_under(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.starts_with('/') || rel.starts_with('\\') {
        return None;
    }
    let rel_path = Path::new(rel);
    for comp in rel_path.components() {
        match comp {
            std::path::Component::Normal(_) => {}
            _ => return None,
        }
    }
    Some(base_dir.join(rel_path))
}

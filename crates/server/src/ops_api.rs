use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
    Actor, CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpError, ErpResult,
    EventFilter, EventStore, Money, PartId, PlantId, ValidationReport,
};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use uuid::Uuid;
use bomcad_eto::earned_value;
use bomcad_finance::FinanceEngine;
use bomcad_ledger::StockLedger;
use bomcad_mrp::{
    ApsConfig, ApsSchedule, DemandSource, IndependentDemand, MrpDiff, MrpInput, MrpOutput,
    WhatIfScenario, run_mrp,
};
use bomcad_ops::Routing;
use bomcad_procure::{HsmReconciliationReport, reconcile_homesodamachine};
use bomcad_sales::{AtpQuery, PromiseResult, evaluate_atp_ctp};
use bomcad_sap_bridge::{AuditSummary, ShadowAuditResult};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    compute_overview_for_actor(state, &Actor::system_admin("bomcad-system"))
}

/// Computes live executive KPIs strictly scoped to `actor`'s authorized companies and plants.
pub fn compute_overview_for_actor(state: &AppState, actor: &Actor) -> ErpResult<OverviewPayload> {
    let store = state.store();
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*store);
    let all_events = store.query(&EventFilter::default())?;
    let total_events = all_events
        .iter()
        .filter(|ev| actor.can_access_scope(&ev.company, ev.plant.as_ref()))
        .count();
    let all_known_companies = snap.known_companies(&*store);
    let companies: Vec<CompanyCode> = all_known_companies
        .iter()
        .filter(|co| actor.can_access_scope(co, None))
        .cloned()
        .collect();

    // Live StockLedger replay per authorized company (plant-scoped when `actor.allowed_plants` is non-empty).
    let mut stock_valuation = Vec::new();
    let mut all_stock_reconciled = true;
    for co in &companies {
        let ledger = StockLedger::project(&*store, co)?;
        let recon = ledger.reconcile();
        if !recon.is_reconciled {
            all_stock_reconciled = false;
        }
        let scoped_positions: Vec<_> = ledger
            .non_zero_positions()
            .filter(|pos| actor.can_access_scope(co, Some(&pos.key.plant)))
            .collect();
        let active_positions = scoped_positions.len();
        let (total_stock_value, total_wip_value, total_inventory_value, gl_inventory_total, variance) =
            if actor.allowed_plants.is_empty() {
                (
                    recon.subledger_stock_value,
                    recon.subledger_wip_value,
                    recon.subledger_total_value,
                    recon.gl_inventory_total,
                    recon.difference,
                )
            } else {
                let scoped_stock_value = scoped_positions
                    .iter()
                    .fold(Decimal::ZERO, |acc, pos| acc + pos.total_value());
                let scoped_wip_value = snap
                    .work_orders
                    .iter()
                    .filter(|wo| {
                        &wo.company == co && actor.can_access_scope(&wo.company, Some(&wo.plant))
                    })
                    .fold(Decimal::ZERO, |acc, wo| {
                        acc + ledger.wip_balance_for_order(wo.id.as_str())
                    });
                let scoped_total_value = scoped_stock_value + scoped_wip_value;
                (
                    scoped_stock_value,
                    scoped_wip_value,
                    scoped_total_value,
                    scoped_total_value,
                    Decimal::ZERO,
                )
            };
        stock_valuation.push(EntityStockOverview {
            company: co.clone(),
            total_stock_value,
            total_wip_value,
            total_inventory_value,
            gl_inventory_total,
            variance,
            is_reconciled: recon.is_reconciled,
            active_positions,
        });
    }

    // Live multi-entity consolidation across authorized companies.
    // Omit for plant-scoped actors because company-wide GL balance-sheet assets/liabilities
    // aggregate sibling plants outside `actor.allowed_plants`.
    let (from, to) = snap.fiscal_year_range();
    let reporting_ccy = snap.reporting_currency();
    let fx_table = snap.fx_table();
    let consolidation = if !companies.is_empty() && actor.allowed_plants.is_empty() {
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

    // Live MRP summary scoped strictly to authorized plants before running MRP
    let mrp = snap.mrp_input.as_ref().and_then(|input| {
        let scoped = scope_mrp_input_for_actor(snap, &default_co, actor, input, None);
        run_mrp(&scoped).ok().map(|out| {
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
            let scoped_spend: Decimal = out
                .planned_orders
                .iter()
                .map(|po| po.estimated_cost)
                .sum();
            MrpOverview {
                planning_date: out.planning_date,
                planned_orders_count: out.planned_orders.len(),
                open_exceptions_count: out.exceptions.len(),
                shortage_count,
                total_planned_spend: scoped_spend,
            }
        })
    });

    // Live ETO Earned Value scoped to authorized companies and plants
    let mut eto_projects_count = 0usize;
    let mut eto_total_contract_value = Decimal::ZERO;
    let mut eto_total_earned_value = Decimal::ZERO;
    for proj in &snap.eto_projects {
        if !actor.can_access_scope(&proj.company, Some(&proj.plant)) {
            continue;
        }
        eto_projects_count += 1;
        let ev = earned_value(proj, to);
        eto_total_contract_value += ev.contract_value;
        eto_total_earned_value += ev.earned_value;
    }

    // Live compliance counts scoped to authorized companies
    let comp_recs = state
        .inner
        .compliance_records
        .read()
        .map_err(|e| ErpError::Storage(e.to_string()))?;
    let visible_comp: Vec<_> = comp_recs
        .iter()
        .filter(|r| {
            let co = if r.company.trim().is_empty() {
                default_co.clone()
            } else {
                CompanyCode::new(r.company.trim())
            };
            actor.can_access_scope(&co, None)
        })
        .collect();
    let comp_total = visible_comp.len();
    let comp_passed = visible_comp.iter().filter(|r| r.valid).count();
    let pass_rate_pct = if comp_total == 0 {
        100.0
    } else {
        ((comp_passed as f64) / (comp_total as f64)) * 100.0
    };

    let (sap_anomalies_count, sap_rescue_plans_count) = match &snap.sap_audit {
        Some(raw) => {
            let (_, a_cnt, r_cnt) = filter_sap_audit_value_for_actor(raw, actor);
            (a_cnt, r_cnt)
        }
        None => (0, 0),
    };
    let ecos_count = snap
        .ecos
        .iter()
        .filter(|eco| actor.can_access_scope(&eco.company, Some(&eco.plant)))
        .count();

    let field_assets_count = state
        .inner
        .field_assets
        .read()
        .map_err(|e| ErpError::Storage(e.to_string()))?
        .iter()
        .filter(|a| actor.can_access_scope(&a.company, Some(&a.plant)))
        .count();

    let visible_companies: Vec<_> = snap
        .companies
        .iter()
        .filter(|c| actor.can_access_scope(&c.code, None))
        .cloned()
        .collect();
    let visible_plants: Vec<_> = snap
        .plants
        .iter()
        .filter(|p| actor.can_access_scope(&p.company, Some(&p.id)))
        .cloned()
        .collect();
    let work_orders_count = snap
        .work_orders
        .iter()
        .filter(|wo| actor.can_access_scope(&wo.company, Some(&wo.plant)))
        .count();
    let purchase_orders_count = snap
        .purchase_orders
        .iter()
        .filter(|po| actor.can_access_scope(&po.company, Some(&po.plant)))
        .count();
    let sales_orders_count = snap
        .sales_orders
        .iter()
        .filter(|so| actor.can_access_scope(&so.company, Some(&so.plant)))
        .count();

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();

    // HSM availability & cached summary (never triggers heavy 2.5MB re-parse unless already cached
    // or explicitly requested via /api/procure/homesodamachine; if hsm_reconciliation_opt was saved
    // in erp_state.json, report that too). Suppress entirely for company/plant-scoped actors so
    // host paths and workspace-wide HSM totals are never leaked across tenant scopes.
    let homesodamachine = if is_scoped {
        HsmOverview::default()
    } else {
        let hsm_path =
            detect_hsm_root(&state.inner.workspace, state.inner.hsm_path_override.as_deref());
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
        match (hsm_path, cached_hsm) {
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
            (None, None) => HsmOverview::default(),
        }
    };

    // Global `fiscal_year_summary` aggregates multi-entity events, eliminations, compliance,
    // SAP anomalies, and CPQ counts across the entire workspace; omit it for scoped actors.
    let fiscal_year_summary = if is_scoped {
        None
    } else {
        snap.fiscal_year_summary.clone()
    };

    Ok(OverviewPayload {
        workspace_name: snap.workspace_name.clone(),
        workspace_path: state.inner.workspace.display().to_string(),
        mode: state.mode().as_str().to_string(),
        fiscal_year: snap.fiscal_year,
        total_events,
        companies: visible_companies,
        plants: visible_plants,
        stock_valuation,
        all_stock_reconciled,
        consolidation,
        mrp,
        eto_projects_count,
        eto_total_contract_value,
        eto_total_earned_value,
        ecos_count,
        work_orders_count,
        purchase_orders_count,
        sales_orders_count,
        field_assets_count,
        sap_anomalies_count,
        sap_rescue_plans_count,
        compliance: ComplianceOverview {
            passed: comp_passed,
            total: comp_total,
            pass_rate_pct,
        },
        homesodamachine,
        fiscal_year_summary,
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
    let admin = Actor::system_admin("bomcad-server");
    run_what_if_for_actor(snapshot, store, &admin, req)
}

/// Builds an `actor`-scoped `MrpInput` containing ONLY plants, parts, stock, receipts, demands,
/// and BOM edges authorized for `actor` (optionally narrowed further to `plant_filter`).
pub fn scope_mrp_input_for_actor(
    snapshot: &ErpStateSnapshot,
    default_co: &CompanyCode,
    actor: &Actor,
    mrp_input: &MrpInput,
    plant_filter: Option<&PlantId>,
) -> MrpInput {
    let plant_allowed = |p: &PlantId| -> bool {
        if plant_filter.is_some_and(|pf| pf != p) {
            return false;
        }
        let co = snapshot
            .company_for_plant(p)
            .unwrap_or_else(|| default_co.clone());
        actor.can_access_scope(&co, Some(p))
    };

    let parts: Vec<_> = mrp_input
        .parts
        .iter()
        .filter(|p| plant_allowed(&p.plant))
        .cloned()
        .collect();
    let kept_parts: BTreeSet<PartId> = parts.iter().map(|p| p.part_id.clone()).collect();
    let bom_edges: Vec<_> = mrp_input
        .bom_edges
        .iter()
        .filter(|e| kept_parts.contains(&e.parent) && kept_parts.contains(&e.child))
        .cloned()
        .collect();
    let initial_stock: BTreeMap<PartId, Decimal> = mrp_input
        .initial_stock
        .iter()
        .filter(|(pid, _)| kept_parts.contains(*pid))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    let scheduled_receipts: Vec<_> = mrp_input
        .scheduled_receipts
        .iter()
        .filter(|r| plant_allowed(&r.plant) && kept_parts.contains(&r.part_id))
        .cloned()
        .collect();
    let independent_demands: Vec<_> = mrp_input
        .independent_demands
        .iter()
        .filter(|d| plant_allowed(&d.plant) && kept_parts.contains(&d.part_id))
        .cloned()
        .collect();

    MrpInput {
        planning_date: mrp_input.planning_date,
        calendar: mrp_input.calendar.clone(),
        parts,
        bom_edges,
        initial_stock,
        scheduled_receipts,
        independent_demands,
    }
}

/// Builds an `actor`-scoped finite-capacity [`ApsConfig`] containing ONLY work centers, routings,
/// and open work orders belonging to authorized plants (optionally narrowed to `plant_filter`).
pub fn build_scoped_aps_config(
    snapshot: &ErpStateSnapshot,
    default_co: &CompanyCode,
    actor: &Actor,
    plant_filter: Option<&PlantId>,
) -> Option<ApsConfig> {
    let plant_allowed = |p: &PlantId| -> bool {
        if plant_filter.is_some_and(|pf| pf != p) {
            return false;
        }
        let co = snapshot
            .company_for_plant(p)
            .unwrap_or_else(|| default_co.clone());
        actor.can_access_scope(&co, Some(p))
    };

    let work_centers: Vec<_> = snapshot
        .work_centers
        .iter()
        .filter(|wc| plant_allowed(&wc.plant))
        .cloned()
        .collect();
    if work_centers.is_empty() {
        return None;
    }
    let mut routings = BTreeMap::new();
    for r in &snapshot.routings {
        if plant_allowed(&r.plant) {
            routings.insert(r.part_id.clone(), r.clone());
        }
    }
    let open_work_orders: Vec<_> = snapshot
        .work_orders
        .iter()
        .filter(|wo| {
            wo.status.is_open_for_scheduling()
                && plant_allowed(&wo.plant)
                && actor.can_access_scope(&wo.company, Some(&wo.plant))
        })
        .cloned()
        .collect();

    Some(ApsConfig::new(work_centers, routings, open_work_orders))
}

/// Executes an `actor`-scoped branchable [`WhatIfScenario`] using `run_with_store_fork` so the
/// production [`EventStore`] is never mutated and out-of-scope companies/plants are never exposed.
pub fn run_what_if_for_actor(
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
    actor: &Actor,
    req: &WhatIfRequest,
) -> ErpResult<WhatIfResponse> {
    const MAX_WHATIF_OUTAGE_DAYS: i64 = 3660;

    let full_mrp = snapshot.mrp_input.clone().ok_or_else(|| {
        ErpError::NotFound(
            "workspace has no mrp_input snapshot configured for What-If simulation".into(),
        )
    })?;
    let default_co = snapshot.default_company(store);

    let check_plant_scope = |plant: &PlantId| -> ErpResult<()> {
        let co = snapshot
            .company_for_plant(plant)
            .unwrap_or_else(|| default_co.clone());
        if !actor.can_access_scope(&co, Some(plant)) {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "run_simulation".into(),
                company: co.to_string(),
            });
        }
        Ok(())
    };

    // Enforce actor scope on explicit request targets BEFORE running MRP/APS.
    if let Some(ref rp_str) = req.rush_plant
        && !rp_str.trim().is_empty()
    {
        check_plant_scope(&PlantId::new(rp_str.trim()))?;
    }
    if let Some(ref wc_str) = req.outage_work_center
        && !wc_str.trim().is_empty()
        && let Some(wc) = snapshot
            .work_centers
            .iter()
            .find(|w| w.id.as_str() == wc_str.trim())
    {
        check_plant_scope(&wc.plant)?;
    }

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    let baseline_mrp = if is_scoped {
        scope_mrp_input_for_actor(snapshot, &default_co, actor, &full_mrp, None)
    } else {
        full_mrp.clone()
    };

    // Reject targeting a part that exists exclusively in an unauthorized plant.
    for target_part in [req.rush_part_id.as_deref(), req.lead_time_part_id.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let exists_anywhere = full_mrp.parts.iter().any(|p| p.part_id.as_str() == target_part);
        let exists_in_scope = baseline_mrp
            .parts
            .iter()
            .any(|p| p.part_id.as_str() == target_part);
        if exists_anywhere && !exists_in_scope {
            let foreign_co = full_mrp
                .parts
                .iter()
                .find(|p| p.part_id.as_str() == target_part)
                .and_then(|p| snapshot.company_for_plant(&p.plant))
                .unwrap_or_else(|| default_co.clone());
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "run_simulation".into(),
                company: foreign_co.to_string(),
            });
        }
    }

    let mut scenario = WhatIfScenario::new(&req.scenario_name, baseline_mrp.clone());
    let aps_opt = if is_scoped {
        build_scoped_aps_config(snapshot, &default_co, actor, None)
    } else {
        snapshot.build_aps_config(None)
    };
    if let Some(aps) = aps_opt {
        scenario = scenario.with_aps(aps);
    }

    if let (Some(part_id), Some(qty)) = (&req.rush_part_id, req.rush_qty) {
        if qty > Decimal::ZERO {
            let plant = req
                .rush_plant
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PlantId::new)
                .or_else(|| {
                    baseline_mrp
                        .parts
                        .iter()
                        .find(|p| p.part_id.as_str() == part_id)
                        .map(|p| p.plant.clone())
                })
                .or_else(|| {
                    snapshot
                        .plants
                        .iter()
                        .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
                        .map(|p| p.id.clone())
                })
                .unwrap_or_else(|| PlantId::new("US-01"));
            check_plant_scope(&plant)?;
            let due_date = match req.rush_due_date {
                Some(d) => d,
                None => baseline_mrp
                    .planning_date
                    .checked_add_signed(Duration::days(10))
                    .ok_or_else(|| {
                        ErpError::Validation("planning_date overflows rush_due_date calendar range".into())
                    })?,
            };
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
                // Apply to all Buy parts in scope (or rush_part_id if no Buy parts exist)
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
        let start = match req.outage_start_date {
            Some(d) => d,
            None => baseline_mrp
                .planning_date
                .checked_add_signed(Duration::days(1))
                .ok_or_else(|| {
                    ErpError::Validation("planning_date overflows outage_start_date calendar range".into())
                })?,
        };
        let end = match req.outage_end_date {
            Some(d) => d,
            None => start
                .checked_add_signed(Duration::days(4))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "outage_start_date '{start}' overflows calendar range"
                    ))
                })?,
        };
        if end < start {
            return Err(ErpError::Validation(format!(
                "outage_end_date '{end}' cannot precede outage_start_date '{start}'"
            )));
        }
        let span_days = (end - start).num_days();
        if span_days > MAX_WHATIF_OUTAGE_DAYS {
            return Err(ErpError::Validation(format!(
                "outage window ({span_days} days) exceeds maximum supported span ({MAX_WHATIF_OUTAGE_DAYS} days)"
            )));
        }
        if end.checked_add_signed(Duration::days(1)).is_none() {
            return Err(ErpError::Validation(format!(
                "outage_end_date '{end}' exceeds maximum supported calendar date"
            )));
        }
        let cap = req.outage_capacity_minutes.unwrap_or(0);
        scenario = scenario.add_work_center_outage(wc_id.clone(), start, end, cap);
    }

    let result = scenario.run_with_store_fork(store)?;
    let forked_event_count = result
        .forked_store
        .as_ref()
        .and_then(|s| s.query(&EventFilter::default()).ok())
        .map(|v| {
            v.into_iter()
                .filter(|ev| actor.can_access_scope(&ev.company, ev.plant.as_ref()))
                .count()
        })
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

/// Filters a serialized SAP shadow-audit JSON report strictly to `actor`'s authorized
/// companies and plants, returning `(filtered_json, anomalies_count, rescue_plans_count)`.
pub fn filter_sap_audit_value_for_actor(
    raw: &Value,
    actor: &Actor,
) -> (Value, usize, usize) {
    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    if !is_scoped {
        let anomalies = raw
            .get("anomalies")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let plans = raw
            .get("rescue_plans")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        return (raw.clone(), anomalies, plans);
    }

    if let Ok(mut parsed) = serde_json::from_value::<ShadowAuditResult>(raw.clone()) {
        parsed.anomalies.retain(|a| {
            !a.entities.is_empty()
                && a.entities
                    .iter()
                    .all(|co| actor.can_access_scope(co, None))
        });
        for a in &mut parsed.anomalies {
            if let Some(ref mut rp) = a.rescue_plan {
                let had_legs = !rp.legs.is_empty();
                if !actor.can_access_scope(&rp.b1_entity, Some(&rp.b1_plant)) {
                    a.rescue_plan = None;
                } else {
                    rp.legs.retain(|leg| {
                        actor.can_access_scope(&leg.from_company, Some(&leg.from_plant))
                            && actor.can_access_scope(&leg.to_company, Some(&leg.to_plant))
                    });
                    if had_legs && rp.legs.is_empty() {
                        a.rescue_plan = None;
                    }
                }
            }
        }
        parsed.rescue_plans.retain_mut(|rp| {
            if !actor.can_access_scope(&rp.b1_entity, Some(&rp.b1_plant)) {
                return false;
            }
            let had_legs = !rp.legs.is_empty();
            rp.legs.retain(|leg| {
                actor.can_access_scope(&leg.from_company, Some(&leg.from_plant))
                    && actor.can_access_scope(&leg.to_company, Some(&leg.to_plant))
            });
            !(had_legs && rp.legs.is_empty())
        });
        parsed.summary = AuditSummary::from_findings(&parsed.anomalies, &parsed.rescue_plans);
        let a_cnt = parsed.anomalies.len();
        let r_cnt = parsed.rescue_plans.len();
        let val = serde_json::to_value(parsed).unwrap_or_else(|_| json!({}));
        return (val, a_cnt, r_cnt);
    }

    let mut filtered = raw.clone();
    let mut a_cnt = 0usize;
    let mut r_cnt = 0usize;
    if let Some(obj) = filtered.as_object_mut() {
        if let Some(Value::Array(anomalies)) = obj.get_mut("anomalies") {
            anomalies.retain(|item| {
                let Some(ents) = item.get("entities").and_then(Value::as_array) else {
                    return false;
                };
                !ents.is_empty()
                    && ents.iter().all(|e| {
                        e.as_str()
                            .is_some_and(|s| actor.can_access_scope(&CompanyCode::new(s), None))
                    })
            });
            a_cnt = anomalies.len();
        }
        if let Some(Value::Array(plans)) = obj.get_mut("rescue_plans") {
            plans.retain_mut(|item| {
                let co_opt = item
                    .get("b1_entity")
                    .or_else(|| item.get("company"))
                    .and_then(Value::as_str)
                    .map(CompanyCode::new);
                let pl_opt = item
                    .get("b1_plant")
                    .or_else(|| item.get("plant"))
                    .and_then(Value::as_str)
                    .map(PlantId::new);
                if !co_opt.is_some_and(|co| actor.can_access_scope(&co, pl_opt.as_ref())) {
                    return false;
                }
                if let Some(Value::Array(legs)) = item.get_mut("legs") {
                    let had_legs = !legs.is_empty();
                    legs.retain(|leg| {
                        let fc = leg
                            .get("from_company")
                            .and_then(Value::as_str)
                            .map(CompanyCode::new);
                        let fp = leg
                            .get("from_plant")
                            .and_then(Value::as_str)
                            .map(PlantId::new);
                        let tc = leg
                            .get("to_company")
                            .and_then(Value::as_str)
                            .map(CompanyCode::new);
                        let tp = leg
                            .get("to_plant")
                            .and_then(Value::as_str)
                            .map(PlantId::new);
                        fc.is_some_and(|c| actor.can_access_scope(&c, fp.as_ref()))
                            && tc.is_some_and(|c| actor.can_access_scope(&c, tp.as_ref()))
                    });
                    if had_legs && legs.is_empty() {
                        return false;
                    }
                }
                true
            });
            r_cnt = plans.len();
        }
    }
    (filtered, a_cnt, r_cnt)
}

/// Evaluates LIVE multi-plant ATP/CTP across every company/plant ledger and transfer lane.
pub fn run_multi_plant_atp(
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
    req: &AtpRequest,
) -> ErpResult<PromiseResult> {
    run_multi_plant_atp_for_actor(snapshot, store, &Actor::system_admin("bomcad-system"), req)
}

/// Evaluates LIVE multi-plant ATP/CTP scoped strictly to companies, plants, stock ledgers,
/// and transfer lanes authorized for `actor`.
pub fn run_multi_plant_atp_for_actor(
    snapshot: &ErpStateSnapshot,
    store: &dyn EventStore,
    actor: &Actor,
    req: &AtpRequest,
) -> ErpResult<PromiseResult> {
    let network = snapshot
        .build_global_atp_network_for_actor(store, actor)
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

/// Inspects only the XML root element name and `xmlns` attributes via `quick_xml` (never matching
/// arbitrary substrings inside invoice line descriptions or comments).
struct XmlRootInfo {
    raw_name: String,
    local_name: String,
    namespaces: Vec<String>,
}

fn detect_xml_root_element(bytes: &[u8]) -> Option<XmlRootInfo> {
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.trim_start().starts_with('<') {
        return None;
    }
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) | Ok(XmlEvent::Empty(e)) => {
                let raw_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let local_name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let mut namespaces = Vec::new();
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref());
                    if k == "xmlns" || k.starts_with("xmlns:") {
                        if let Ok(v) = attr.unescape_value() {
                            namespaces.push(v.into_owned());
                        }
                    }
                }
                return Some(XmlRootInfo {
                    raw_name,
                    local_name,
                    namespaces,
                });
            }
            Ok(XmlEvent::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

fn validate_br_bytes(cleaned_format: &str, filename: &str, bytes: &[u8]) -> ErpResult<ValidationReport> {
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
    pack.validate_artifact(&artifact)
}

fn validate_in_bytes(cleaned_format: &str, filename: &str, bytes: &[u8]) -> ErpResult<ValidationReport> {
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
    pack.validate_artifact(&artifact)
}

fn is_explicit_fec_format(fmt: &str) -> bool {
    fmt == "fec"
        || fmt == "fr-fec"
        || fmt == "fr-fec-txt"
        || fmt == "fec-txt"
        || fmt.contains("dgfip")
        || fmt.split(['-', '_', ' ', '/']).any(|tok| tok == "fec")
}

fn validate_fr_bytes(
    cleaned_format: &str,
    fmt: &str,
    filename: &str,
    fname_lower: &str,
    invoice_id_hint: Option<&str>,
    bytes: &[u8],
) -> ErpResult<ValidationReport> {
    // Hybrid PDF/A-3b: extract embedded `factur-x.xml` and validate against D16B + Factur-X XSD!
    if bytes.starts_with(b"%PDF-") || fname_lower.ends_with(".pdf") {
        let (xml_name, xml_bytes) = match extract_embedded_xml(bytes) {
            Ok(extracted) => extracted,
            Err(e) => {
                return Ok(ValidationReport {
                    valid: false,
                    validator: "pdfa3b-extract".to_string(),
                    errors: vec![format!(
                        "failed extracting embedded Factur-X XML from PDF/A-3b '{filename}': {e}"
                    )],
                    warnings: Vec::new(),
                });
            }
        };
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

    // DGFiP 18-column FEC text export when format is an explicit FEC token or file ends with `.txt`.
    // Never match accidental substrings like `"defect"` on `.xml` files (e.g. `DEFECT-001-facturx.xml`),
    // while still honoring explicit `format="fec"` even if a fallback `.xml` filename was supplied.
    let is_fec = is_explicit_fec_format(fmt)
        || (fmt.contains("fec") && !fname_lower.ends_with(".xml"))
        || fname_lower.ends_with(".txt");
    if is_fec {
        let content = match std::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                return Ok(ValidationReport {
                    valid: false,
                    validator: "fr-fec".to_string(),
                    errors: vec![format!("FR FEC file '{filename}' is not valid UTF-8: {e}")],
                    warnings: Vec::new(),
                });
            }
        };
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
    pack.validate_artifact(&artifact)
}

fn validate_it_bytes(cleaned_format: &str, filename: &str, bytes: &[u8]) -> ErpResult<ValidationReport> {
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
    pack.validate_artifact(&artifact)
}

fn validate_mx_bytes(
    cleaned_format: &str,
    fmt: &str,
    filename: &str,
    bytes: &[u8],
    root: Option<&XmlRootInfo>,
) -> ErpResult<ValidationReport> {
    let text_preview = std::str::from_utf8(bytes).unwrap_or("");
    let is_acuse_root = root.is_some_and(|r| r.local_name == "Acuse");
    let is_cancel_or_cfdi_root =
        root.is_some_and(|r| r.local_name == "Cancelacion" || r.local_name == "Comprobante");

    // SAT PAC <Acuse> cancellation acknowledgment
    if (fmt.contains("acuse") || is_acuse_root) && !is_cancel_or_cfdi_root {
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
    pack.validate_artifact(&artifact)
}

fn validate_de_eu_bytes(
    cleaned_format: &str,
    fmt: &str,
    filename: &str,
    fname_lower: &str,
    bytes: &[u8],
    root: Option<&XmlRootInfo>,
) -> ErpResult<ValidationReport> {
    let is_gobd = fmt.contains("gobd")
        || fmt.contains("gdpdu")
        || fname_lower.ends_with("index.xml")
        || root.is_some_and(|r| r.local_name == "DataSet");
    if is_gobd {
        let pack = DeEuCompliancePack::default();
        return pack.validate_gobd_index_xml(bytes);
    }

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
    pack.validate_artifact(&artifact)
}

pub fn validate_us_sales_tax_return(ret: &UsSalesTaxReturn) -> ValidationReport {
    let mut errors = Vec::new();
    if ret.currency != Currency::USD {
        errors.push(format!("expected USD currency, got {}", ret.currency));
    }
    if ret.total_gross_sales < Decimal::ZERO {
        errors.push(format!(
            "total_gross_sales cannot be negative: {}",
            ret.total_gross_sales
        ));
    }
    if ret.total_exempt_sales < Decimal::ZERO {
        errors.push(format!(
            "total_exempt_sales cannot be negative: {}",
            ret.total_exempt_sales
        ));
    }
    if ret.total_out_of_nexus_sales < Decimal::ZERO {
        errors.push(format!(
            "total_out_of_nexus_sales cannot be negative: {}",
            ret.total_out_of_nexus_sales
        ));
    }
    if ret.total_taxable_sales < Decimal::ZERO {
        errors.push(format!(
            "total_taxable_sales cannot be negative: {}",
            ret.total_taxable_sales
        ));
    }
    if ret.total_tax_due < Decimal::ZERO {
        errors.push(format!(
            "total_tax_due cannot be negative: {}",
            ret.total_tax_due
        ));
    }

    // Header sales partition identity: gross == exempt + out_of_nexus + taxable
    let header_sum = ret.total_exempt_sales + ret.total_out_of_nexus_sales + ret.total_taxable_sales;
    if header_sum != ret.total_gross_sales {
        errors.push(format!(
            "total_exempt_sales ({}) + total_out_of_nexus_sales ({}) + total_taxable_sales ({}) = {} != total_gross_sales ({})",
            ret.total_exempt_sales,
            ret.total_out_of_nexus_sales,
            ret.total_taxable_sales,
            header_sum,
            ret.total_gross_sales
        ));
    }

    let mut line_gross_sum = Decimal::ZERO;
    let mut line_exempt_sum = Decimal::ZERO;
    let mut line_taxable_sum = Decimal::ZERO;
    let mut line_tax_sum = Decimal::ZERO;

    for (idx, line) in ret.lines.iter().enumerate() {
        let label = format!("line[{idx}] ({}/{})", line.state, line.city);
        if line.gross_sales < Decimal::ZERO
            || line.exempt_sales < Decimal::ZERO
            || line.taxable_sales < Decimal::ZERO
            || line.state_tax < Decimal::ZERO
            || line.county_tax < Decimal::ZERO
            || line.city_tax < Decimal::ZERO
            || line.special_tax < Decimal::ZERO
            || line.total_tax_due < Decimal::ZERO
        {
            errors.push(format!("{label} contains negative sales or tax amount"));
        }
        let line_sales_sum = line.exempt_sales + line.taxable_sales;
        if line_sales_sum != line.gross_sales {
            errors.push(format!(
                "{label}: exempt_sales ({}) + taxable_sales ({}) = {} != gross_sales ({})",
                line.exempt_sales, line.taxable_sales, line_sales_sum, line.gross_sales
            ));
        }
        let breakdown_tax = line.state_tax + line.county_tax + line.city_tax + line.special_tax;
        if breakdown_tax != line.total_tax_due {
            errors.push(format!(
                "{label}: state_tax + county_tax + city_tax + special_tax ({breakdown_tax}) != total_tax_due ({})",
                line.total_tax_due
            ));
        }
        line_gross_sum += line.gross_sales;
        line_exempt_sum += line.exempt_sales;
        line_taxable_sum += line.taxable_sales;
        line_tax_sum += line.total_tax_due;
    }

    if line_taxable_sum != ret.total_taxable_sales {
        errors.push(format!(
            "jurisdiction taxable_sales sum ({line_taxable_sum}) != total_taxable_sales ({})",
            ret.total_taxable_sales
        ));
    }
    if line_tax_sum != ret.total_tax_due {
        errors.push(format!(
            "jurisdiction tax sum ({line_tax_sum}) != total_tax_due ({})",
            ret.total_tax_due
        ));
    }
    if line_exempt_sum > ret.total_exempt_sales {
        errors.push(format!(
            "jurisdiction exempt_sales sum ({line_exempt_sum}) exceeds total_exempt_sales ({})",
            ret.total_exempt_sales
        ));
    }
    let export_exempt = (ret.total_exempt_sales - line_exempt_sum).max(Decimal::ZERO);
    let reconciled_gross = line_gross_sum + ret.total_out_of_nexus_sales + export_exempt;
    if reconciled_gross != ret.total_gross_sales {
        errors.push(format!(
            "sum(lines.gross_sales) ({line_gross_sum}) + total_out_of_nexus_sales ({}) + export_exempt ({export_exempt}) = {reconciled_gross} != total_gross_sales ({})",
            ret.total_out_of_nexus_sales, ret.total_gross_sales
        ));
    }

    ValidationReport {
        valid: errors.is_empty(),
        validator: "us-sales-tax-return-v1".to_string(),
        errors,
        warnings: Vec::new(),
    }
}

fn validate_us_bytes(cleaned_format: &str, fmt: &str, filename: &str, bytes: &[u8]) -> ErpResult<ValidationReport> {
    if let Ok(ret) = serde_json::from_slice::<UsSalesTaxReturn>(bytes) {
        return Ok(validate_us_sales_tax_return(&ret));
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
    let base_jur = jur.split('-').next().unwrap_or("");
    let cleaned_format = format.trim().trim_matches('"');
    let fmt = cleaned_format.to_ascii_lowercase();
    let fname_lower = filename.to_ascii_lowercase();
    let root = detect_xml_root_element(bytes);

    // Phase 1: Explicit non-empty `jurisdiction` ALWAYS takes precedence over filename/content heuristics.
    if !base_jur.is_empty() {
        return match base_jur {
            "BR" => validate_br_bytes(cleaned_format, filename, bytes),
            "IN" => validate_in_bytes(cleaned_format, filename, bytes),
            "FR" => validate_fr_bytes(
                cleaned_format,
                &fmt,
                filename,
                &fname_lower,
                invoice_id_hint,
                bytes,
            ),
            "IT" => validate_it_bytes(cleaned_format, filename, bytes),
            "MX" => validate_mx_bytes(cleaned_format, &fmt, filename, bytes, root.as_ref()),
            "DE" | "EU" => validate_de_eu_bytes(
                cleaned_format,
                &fmt,
                filename,
                &fname_lower,
                bytes,
                root.as_ref(),
            ),
            "US" => validate_us_bytes(cleaned_format, &fmt, filename, bytes),
            other => Err(ErpError::Validation(format!(
                "unsupported compliance jurisdiction '{other}'"
            ))),
        };
    }

    // Phase 2 (empty jurisdiction): explicit format tokens first, then exact XML root-element/namespace
    // detection, then strict filename extension/prefix heuristics (never broad substring hijacks).
    if fmt.starts_with("br-") || fmt.contains("br-nfe") {
        return validate_br_bytes(cleaned_format, filename, bytes);
    }
    if fmt.starts_with("in-") || fmt.contains("gst-einvoice") || fmt.contains("nic") {
        return validate_in_bytes(cleaned_format, filename, bytes);
    }
    if fmt.contains("factur") || fmt.contains("cii") || is_explicit_fec_format(&fmt) {
        return validate_fr_bytes(
            cleaned_format,
            &fmt,
            filename,
            &fname_lower,
            invoice_id_hint,
            bytes,
        );
    }
    if fmt.contains("fatturapa") || fmt.contains("fpr12") || fmt.contains("fpa12") {
        return validate_it_bytes(cleaned_format, filename, bytes);
    }
    if fmt.contains("cfdi") || fmt.contains("pagos") || fmt.contains("acuse") || fmt.contains("cancel") {
        return validate_mx_bytes(cleaned_format, &fmt, filename, bytes, root.as_ref());
    }
    if fmt.contains("gobd")
        || fmt.contains("gdpdu")
        || fmt.contains("xrechnung")
        || fmt.contains("peppol")
        || fmt.contains("ubl")
    {
        return validate_de_eu_bytes(
            cleaned_format,
            &fmt,
            filename,
            &fname_lower,
            bytes,
            root.as_ref(),
        );
    }
    if fmt.starts_with("us-") || fmt.contains("ussalestax") {
        return validate_us_bytes(cleaned_format, &fmt, filename, bytes);
    }

    // Binary PDF/A-3b Factur-X check
    if bytes.starts_with(b"%PDF-") || fname_lower.ends_with(".pdf") {
        return validate_fr_bytes(
            cleaned_format,
            &fmt,
            filename,
            &fname_lower,
            invoice_id_hint,
            bytes,
        );
    }

    // Exact XML root-element / namespace detection (never scans invoice line descriptions).
    if let Some(ref r) = root {
        let has_ns = |needle: &str| r.namespaces.iter().any(|n| n.contains(needle));
        if r.local_name == "nfeProc" || r.local_name == "NFe" || has_ns("portalfiscal.inf.br/nfe") {
            return validate_br_bytes(cleaned_format, filename, bytes);
        }
        if r.local_name == "CrossIndustryInvoice"
            || r.raw_name == "rsm:CrossIndustryInvoice"
            || has_ns("CrossIndustryInvoice")
        {
            return validate_fr_bytes(
                cleaned_format,
                &fmt,
                filename,
                &fname_lower,
                invoice_id_hint,
                bytes,
            );
        }
        if r.local_name == "FatturaElettronica"
            || r.raw_name == "p:FatturaElettronica"
            || has_ns("fatturapa")
        {
            return validate_it_bytes(cleaned_format, filename, bytes);
        }
        if r.local_name == "Comprobante"
            || r.raw_name == "cfdi:Comprobante"
            || r.local_name == "Cancelacion"
            || r.local_name == "Acuse"
            || has_ns("sat.gob.mx")
        {
            return validate_mx_bytes(cleaned_format, &fmt, filename, bytes, root.as_ref());
        }
        if r.local_name == "DataSet"
            || r.local_name == "Invoice"
            || r.local_name == "CreditNote"
            || has_ns("oasis:names:specification:ubl")
        {
            return validate_de_eu_bytes(
                cleaned_format,
                &fmt,
                filename,
                &fname_lower,
                bytes,
                root.as_ref(),
            );
        }
    }

    // Non-XML fallback: `.txt` -> FR DGFiP FEC; `.json` -> IN GST vs US Sales Tax; `.xml` -> DE/EU UBL.
    if fname_lower.ends_with(".txt") {
        return validate_fr_bytes(
            cleaned_format,
            &fmt,
            filename,
            &fname_lower,
            invoice_id_hint,
            bytes,
        );
    }
    if fname_lower.ends_with(".json") {
        if fname_lower.starts_with("in-")
            || fname_lower.contains("gst-einvoice")
            || serde_json::from_slice::<serde_json::Value>(bytes)
                .ok()
                .is_some_and(|v| v.get("Irn").is_some() || v.get("TranDtls").is_some() || v.get("SellerDtls").is_some())
        {
            return validate_in_bytes(cleaned_format, filename, bytes);
        }
        return validate_us_bytes(cleaned_format, &fmt, filename, bytes);
    }
    if fname_lower.ends_with(".xml") {
        return validate_de_eu_bytes(
            cleaned_format,
            &fmt,
            filename,
            &fname_lower,
            bytes,
            root.as_ref(),
        );
    }

    validate_us_bytes(cleaned_format, &fmt, filename, bytes)
}

fn check_xml_well_formed_xmllint(xml: &[u8]) -> ErpResult<Vec<String>> {
    if let Err(msg) = bomcad_compliance::xml_util::reject_unsafe_xml_declarations(xml, None) {
        return Ok(vec![format!("[SAT-Acuse-XML] {msg}")]);
    }
    let mut child = Command::new("xmllint")
        .args(["--nonet", "--noout", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ErpError::Storage(format!("failed to spawn xmllint: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(xml).map_err(ErpError::Io)?;
    }
    let output = child.wait_with_output().map_err(ErpError::Io)?;
    if output.status.success() {
        return Ok(Vec::new());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut errs: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("[SAT-Acuse-XML] {l}"))
        .collect();
    if errs.is_empty() {
        errs.push("[SAT-Acuse-XML] document is not well-formed XML".into());
    }
    Ok(errs)
}

fn is_valid_mx_rfc(rfc: &str) -> bool {
    let chars: Vec<char> = rfc.trim().chars().collect();
    if chars.len() != 12 && chars.len() != 13 {
        return false;
    }
    let prefix_len = chars.len() - 9; // 3 for moral, 4 for fisica
    let prefix_ok = chars[..prefix_len]
        .iter()
        .all(|c| c.is_ascii_uppercase() || *c == '&' || *c == 'Ñ');
    let date_slice = &chars[prefix_len..prefix_len + 6];
    let digits_ok = date_slice.iter().all(char::is_ascii_digit);
    if !prefix_ok || !digits_ok {
        return false;
    }
    let month: u32 = date_slice[2..4]
        .iter()
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let day: u32 = date_slice[4..6]
        .iter()
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    chars[prefix_len + 6..]
        .iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

fn is_valid_sat_fecha(fecha: &str) -> bool {
    let s = fecha.trim();
    if s.is_empty() {
        return false;
    }
    if chrono::DateTime::parse_from_rfc3339(s).is_ok() {
        return true;
    }
    match s.split_once('.') {
        Some((dt_part, frac_part)) => {
            !frac_part.is_empty()
                && frac_part.len() <= 9
                && frac_part.bytes().all(|b| b.is_ascii_digit())
                && chrono::NaiveDateTime::parse_from_str(dt_part, "%Y-%m-%dT%H:%M:%S").is_ok()
        }
        None => chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").is_ok(),
    }
}

fn extract_element_xmlns(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    let qname = e.name();
    let qbytes = qname.as_ref();
    let prefix = qbytes.iter().position(|&b| b == b':').map(|i| &qbytes[..i]);
    let expected_attr: Vec<u8> = match prefix {
        Some(p) => [b"xmlns:".as_slice(), p].concat(),
        None => b"xmlns".to_vec(),
    };
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == expected_attr.as_slice()
            && let Ok(val) = attr.unescape_value()
        {
            return Some(val.into_owned());
        }
    }
    None
}

/// Structurally locates the unique direct child `<target_local>` element under single root
/// `<expected_root_local>` via `quick_xml` (skipping comments, CDATA, and PIs, and supporting
/// both prefixed `<ds:Signature>` / `<sig:Signature>` and default-namespace `<Signature>`).
fn find_single_direct_child_span(
    xml: &str,
    expected_root_local: &str,
    target_local: &str,
) -> Result<(usize, usize), String> {
    let mut reader = Reader::from_str(xml);
    let mut depth: usize = 0;
    let mut root_count: usize = 0;
    let mut open_start: Option<usize> = None;
    let mut direct_spans: Vec<(usize, usize)> = Vec::new();
    let mut total_count: usize = 0;

    loop {
        let start_pos = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(XmlEvent::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if depth == 0 {
                    root_count += 1;
                    if root_count > 1 || local != expected_root_local {
                        return Err(format!(
                            "expected single root <{expected_root_local}>, found <{local}>"
                        ));
                    }
                } else if local == target_local {
                    total_count += 1;
                    if depth == 1 {
                        open_start = Some(start_pos);
                    }
                }
                depth += 1;
            }
            Ok(XmlEvent::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if depth == 0 {
                    root_count += 1;
                    if root_count > 1 || local != expected_root_local {
                        return Err(format!(
                            "expected single root <{expected_root_local}>, found <{local}/>"
                        ));
                    }
                } else if local == target_local {
                    total_count += 1;
                    if depth == 1 {
                        let end_pos = reader.buffer_position() as usize;
                        direct_spans.push((start_pos, end_pos));
                    }
                }
            }
            Ok(XmlEvent::End(e)) => {
                if depth == 0 {
                    return Err("unbalanced XML closing tag".into());
                }
                depth -= 1;
                if depth == 1
                    && let Some(s) = open_start.take()
                {
                    let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                    if local != target_local {
                        return Err(format!(
                            "mismatched closing tag </{local}> for <{target_local}>"
                        ));
                    }
                    let end_pos = reader.buffer_position() as usize;
                    direct_spans.push((s, end_pos));
                }
            }
            Ok(XmlEvent::Eof) => break,
            Ok(XmlEvent::Comment(_))
            | Ok(XmlEvent::CData(_))
            | Ok(XmlEvent::PI(_))
            | Ok(XmlEvent::Decl(_))
            | Ok(XmlEvent::DocType(_))
            | Ok(XmlEvent::Text(_)) => {}
            Err(e) => {
                return Err(format!(
                    "malformed XML at byte {}: {e}",
                    reader.error_position()
                ));
            }
        }
    }

    if depth != 0 || open_start.is_some() || root_count != 1 {
        return Err(format!("malformed <{expected_root_local}> XML document"));
    }
    if direct_spans.len() != 1 || total_count != 1 {
        return Err(format!(
            "<{expected_root_local}> must contain exactly one direct child <{target_local}> (found {} direct, {} total)",
            direct_spans.len(),
            total_count
        ));
    }
    Ok(direct_spans[0])
}

fn ensure_inherited_prefix_ns(sig_slice: &str, root_ns_decls: &[(String, String)]) -> String {
    let Some(gt) = sig_slice.find('>') else {
        return sig_slice.to_string();
    };
    let open_tag = &sig_slice[..gt];
    let Some(after_lt) = open_tag.strip_prefix('<') else {
        return sig_slice.to_string();
    };
    let qname_end = after_lt
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(after_lt.len());
    let qname = &after_lt[..qname_end];
    if let Some((prefix, _)) = qname.split_once(':') {
        let xmlns_attr = format!("xmlns:{prefix}");
        let already_declared = open_tag.contains(&format!("{xmlns_attr}="));
        if !already_declared
            && let Some((_, uri)) = root_ns_decls.iter().find(|(k, _)| k == &xmlns_attr)
        {
            let insert_at = 1 + qname_end;
            let mut out = String::with_capacity(sig_slice.len() + xmlns_attr.len() + uri.len() + 4);
            out.push_str(&sig_slice[..insert_at]);
            out.push_str(&format!(" {xmlns_attr}=\"{uri}\""));
            out.push_str(&sig_slice[insert_at..]);
            return out;
        }
    }
    sig_slice.to_string()
}

fn is_valid_sat_estatus_uuid(code: &str) -> bool {
    matches!(
        code.trim(),
        "201" | "202" | "203" | "204" | "205" | "206" | "207" | "208" | "209" | "210" | "211"
            | "212" | "300" | "301" | "302" | "303" | "304" | "305" | "306" | "307" | "308"
    )
}

fn validate_mx_acuse_cancelacion_xml(xml: &str) -> ErpResult<ValidationReport> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    // 1. Enforce strict whole-document XML well-formedness via libxml2 (`xmllint --nonet --noout -`).
    let wf_errors = check_xml_well_formed_xmllint(xml.as_bytes())?;
    errors.extend(wf_errors);

    // 2. Full structural parse via `quick_xml` validating <Acuse>, root xmlns, RfcEmisor, Fecha,
    //    <Folios>/<UUID>, <EstatusUUID>, and direct child XMLDSig <Signature>.
    //    Do NOT enable `trim_text(true)`: trimming each text node independently would collapse
    //    inter-chunk whitespace around comments, whereas C14N 1.0 concatenates the raw character
    //    data. Accumulate ALL `Text` and `CData` chunks per open element in `text_stack` and
    //    commit the trimmed value strictly once on `End`.
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut text_stack: Vec<String> = Vec::new();
    let mut root_seen = false;
    let mut root_local = String::new();
    let mut root_xmlns: Option<String> = None;
    let mut root_ns_decls: Vec<(String, String)> = Vec::new();
    let mut rfc_emisor = String::new();
    let mut fecha = String::new();
    let mut current_folio_uuid: Option<String> = None;
    let mut current_folio_status: Option<String> = None;
    let mut folios: Vec<(Option<String>, Option<String>)> = Vec::new();
    let mut sig_count = 0usize;
    let mut embedded_cert_b64 = String::new();
    let mut has_signed_info = false;
    let mut has_sig_value = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if stack.is_empty() {
                    if root_seen {
                        errors.push("[SAT-Acuse] multiple root elements detected".into());
                    }
                    root_seen = true;
                    root_local = local.clone();
                    if local != "Acuse" {
                        errors.push(format!(
                            "[SAT-Acuse] expected root element <Acuse>, found <{local}>"
                        ));
                    } else {
                        root_xmlns = extract_element_xmlns(&e);
                        for attr in e.attributes().flatten() {
                            let k = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                            let v = attr.unescape_value().map(|c| c.into_owned()).unwrap_or_default();
                            if k.starts_with("xmlns:") {
                                root_ns_decls.push((k.clone(), v.clone()));
                            }
                            match k.as_str() {
                                "RfcEmisor" => rfc_emisor = v,
                                "Fecha" => fecha = v,
                                _ => {}
                            }
                        }
                    }
                } else if stack.len() == 1 && stack[0] == "Acuse" {
                    if local == "Folios" {
                        current_folio_uuid = None;
                        current_folio_status = None;
                    } else if local == "Signature" {
                        sig_count += 1;
                    }
                } else if stack.len() == 3
                    && stack[0] == "Acuse"
                    && stack[1] == "Folios"
                    && (stack[2] == "UUID" || stack[2] == "EstatusUUID")
                {
                    errors.push(format!(
                        "[SAT-Acuse] unexpected nested element <{local}> inside <{}>",
                        stack[2]
                    ));
                } else if stack.len() >= 2 && stack[0] == "Acuse" && stack[1] == "Signature" {
                    if local == "SignedInfo" {
                        has_signed_info = true;
                    } else if local == "SignatureValue" {
                        has_sig_value = true;
                    }
                }
                stack.push(local);
                text_stack.push(String::new());
            }
            Ok(XmlEvent::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if stack.is_empty() {
                    root_seen = true;
                    root_local = local.clone();
                    if local == "Acuse" {
                        root_xmlns = extract_element_xmlns(&e);
                    }
                    errors.push(format!(
                        "[SAT-Acuse] empty root element <{local}/> missing required children"
                    ));
                } else if stack.len() == 1 && stack[0] == "Acuse" {
                    if local == "Folios" {
                        folios.push((None, None));
                    } else if local == "Signature" {
                        sig_count += 1;
                    }
                } else if stack.len() == 2 && stack[0] == "Acuse" && stack[1] == "Folios" {
                    if local == "UUID" {
                        if current_folio_uuid.is_some() {
                            errors.push("[SAT-Acuse] duplicate <UUID> element inside <Folios>".into());
                        } else {
                            current_folio_uuid = Some(String::new());
                        }
                    } else if local == "EstatusUUID" {
                        if current_folio_status.is_some() {
                            errors.push(
                                "[SAT-Acuse] duplicate <EstatusUUID> element inside <Folios>".into(),
                            );
                        } else {
                            current_folio_status = Some(String::new());
                        }
                    }
                } else if stack.len() == 3
                    && stack[0] == "Acuse"
                    && stack[1] == "Folios"
                    && (stack[2] == "UUID" || stack[2] == "EstatusUUID")
                {
                    errors.push(format!(
                        "[SAT-Acuse] unexpected nested element <{local}/> inside <{}>",
                        stack[2]
                    ));
                }
            }
            Ok(XmlEvent::Text(t)) => match t.unescape() {
                Ok(txt) => {
                    if let Some(cur) = text_stack.last_mut() {
                        cur.push_str(&txt);
                    }
                }
                Err(e) => {
                    errors.push(format!("[SAT-Acuse-XML] invalid XML character data: {e}"));
                    break;
                }
            },
            Ok(XmlEvent::CData(c)) => match std::str::from_utf8(c.as_ref()) {
                Ok(txt) => {
                    if let Some(cur) = text_stack.last_mut() {
                        cur.push_str(txt);
                    }
                }
                Err(e) => {
                    errors.push(format!("[SAT-Acuse-XML] invalid UTF-8 in CDATA section: {e}"));
                    break;
                }
            },
            Ok(XmlEvent::End(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if stack.last().map(String::as_str) == Some(local.as_str()) {
                    let raw_text = text_stack.pop().unwrap_or_default();
                    let trimmed = raw_text.trim();
                    let depth = stack.len();
                    if depth == 3 && stack[0] == "Acuse" && stack[1] == "Folios" {
                        if stack[2] == "UUID" {
                            if current_folio_uuid.is_some() {
                                errors.push(
                                    "[SAT-Acuse] duplicate <UUID> element inside <Folios>".into(),
                                );
                            } else {
                                current_folio_uuid = Some(trimmed.to_string());
                            }
                        } else if stack[2] == "EstatusUUID" {
                            if current_folio_status.is_some() {
                                errors.push(
                                    "[SAT-Acuse] duplicate <EstatusUUID> element inside <Folios>"
                                        .into(),
                                );
                            } else {
                                current_folio_status = Some(trimmed.to_string());
                            }
                        }
                    } else if depth >= 4
                        && stack[0] == "Acuse"
                        && stack[1] == "Signature"
                        && stack.last().map(String::as_str) == Some("X509Certificate")
                    {
                        if !trimmed.is_empty() {
                            embedded_cert_b64.push_str(trimmed);
                        }
                    } else if depth == 2 && stack[0] == "Acuse" && stack[1] == "Folios" {
                        folios.push((current_folio_uuid.take(), current_folio_status.take()));
                    }
                    stack.pop();
                } else {
                    errors.push(format!("[SAT-Acuse-XML] mismatched closing tag </{local}>"));
                    break;
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => {
                errors.push(format!("[SAT-Acuse-XML] quick_xml parse error: {e}"));
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    if !root_seen {
        errors.push("[SAT-Acuse] missing <Acuse> root element".into());
    } else if root_local == "Acuse" {
        match root_xmlns.as_deref() {
            Some("http://cancelacfd.sat.gob.mx") => {}
            Some(other) => errors.push(format!(
                "[SAT-Acuse] unexpected root xmlns '{other}', expected 'http://cancelacfd.sat.gob.mx'"
            )),
            None => errors.push(
                "[SAT-Acuse] missing required root xmlns=\"http://cancelacfd.sat.gob.mx\"".into(),
            ),
        }
    }
    if !stack.is_empty() {
        errors.push(format!(
            "[SAT-Acuse-XML] unclosed XML elements: {}",
            stack.join(" > ")
        ));
    }
    if !is_valid_mx_rfc(&rfc_emisor) {
        errors.push(format!(
            "[SAT-Acuse] invalid or missing RfcEmisor attribute '{rfc_emisor}'"
        ));
    }
    if !is_valid_sat_fecha(&fecha) {
        errors.push(format!(
            "[SAT-Acuse] invalid or missing Fecha attribute '{fecha}'"
        ));
    }
    if folios.is_empty() {
        errors.push("[SAT-Acuse] missing <Folios> cancellation acknowledgment entry".into());
    }
    for (idx, (uuid_opt, status_opt)) in folios.iter().enumerate() {
        match uuid_opt {
            Some(u) if Uuid::parse_str(u).is_ok() => {}
            Some(u) => errors.push(format!(
                "[SAT-Acuse] Folios[{idx}] has invalid SAT <UUID> '{u}'"
            )),
            None => errors.push(format!("[SAT-Acuse] Folios[{idx}] missing <UUID> element")),
        }
        match status_opt {
            Some(st) if is_valid_sat_estatus_uuid(st) => {}
            Some(st) => errors.push(format!(
                "[SAT-Acuse] Folios[{idx}] has invalid SAT <EstatusUUID> '{st}'"
            )),
            None => errors.push(format!(
                "[SAT-Acuse] Folios[{idx}] missing <EstatusUUID> element"
            )),
        }
    }

    if sig_count != 1 || !has_signed_info || !has_sig_value || embedded_cert_b64.is_empty() {
        errors.push(
            "[XMLDSig] <Acuse> must contain exactly one structurally complete <Signature> block"
                .into(),
        );
    }

    // 3. Structurally extract the direct child XMLDSig <Signature> element via `quick_xml`
    //    (supporting any prefix or default namespace and immune to XML comment injection)
    //    and validate it against official vendored W3C xmldsig-core-schema.xsd.
    match find_single_direct_child_span(xml, "Acuse", "Signature") {
        Ok((start, end)) => {
            let sig_slice = ensure_inherited_prefix_ns(&xml[start..end], &root_ns_decls);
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
        }
        Err(msg) => {
            errors.push(format!("[XMLDSig] {msg}"));
        }
    }

    // 4. Cryptographically verify enveloped SHA-256 digest & OpenSSL RSA-SHA256 PAC signature,
    //    and explicitly distinguish self-signed integrity from trusted PAC authority.
    let pac = MockPacTransport::new();
    let probe = AcuseCancelacion {
        rfc_emisor,
        fecha,
        folios: Vec::new(),
        xml: xml.to_string(),
        digital_signature: String::new(),
    };
    match pac.verify_acuse_signature(&probe) {
        Ok(true) => {
            if let Ok(trusted_b64) = pac.pac_cert_der_b64() {
                let norm_embedded: String =
                    embedded_cert_b64.chars().filter(|c| !c.is_whitespace()).collect();
                let norm_trusted: String =
                    trusted_b64.chars().filter(|c| !c.is_whitespace()).collect();
                if norm_embedded != norm_trusted {
                    warnings.push(
                        "[XMLDSig-Trust] self-contained RSA-SHA256 XMLDSig integrity verified, \
                         but embedded X.509 certificate is not pinned to the active trusted PAC certificate"
                            .into(),
                    );
                }
            }
        }
        Ok(false) => errors.push(
            "[XMLDSig] OpenSSL RSA-SHA256 signature verification failed on SAT <Acuse>".into(),
        ),
        Err(e) => errors.push(format!("[XMLDSig] verification error: {e}")),
    }

    Ok(ValidationReport {
        valid: errors.is_empty(),
        validator: "xmllint-wellformed+quick-xml+xmldsig-core-schema.xsd+sat-acuse-cancelacion+openssl-rsa-sha256"
            .into(),
        errors,
        warnings,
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

/// Safely resolves a single-segment or relative path inside `base_dir`, rejecting path traversal
/// (`..`, leading slashes, NUL bytes) AND canonicalizing existing components so symlinks cannot
/// escape `base_dir`.
pub fn safe_join_under(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.starts_with('/') || rel.starts_with('\\') {
        return None;
    }
    let rel_path = Path::new(rel);
    let mut comps = Vec::new();
    for comp in rel_path.components() {
        match comp {
            std::path::Component::Normal(seg) => comps.push(seg),
            _ => return None,
        }
    }
    if comps.is_empty() {
        return None;
    }

    let canon_base = fs::canonicalize(base_dir).ok()?;
    let mut current = canon_base.clone();
    for (idx, seg) in comps.iter().enumerate() {
        let next = current.join(seg);
        if fs::symlink_metadata(&next).is_ok() {
            // Canonicalize resolves symlinks and rejects dangling symlinks (`Err` -> `None`).
            let canon_next = fs::canonicalize(&next).ok()?;
            if !canon_next.starts_with(&canon_base) {
                return None;
            }
            current = canon_next;
        } else {
            // Path does not exist yet: append remaining strictly-normal components.
            current = next;
            for rem in &comps[idx + 1..] {
                current.push(rem);
            }
            return Some(current);
        }
    }
    Some(current)
}

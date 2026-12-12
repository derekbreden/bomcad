//! Horizon 4 Enterprise ERP ops (`erp.*`) intercepted in `bc_call`.
//!
//! Backs the native macOS Enterprise ERP workbench (`Bomcad.app`) directly against live Wave 1–2
//! Rust crates with zero mock data:
//! - `erp.overview`: live multi-entity KPIs, EventStore replay, balanced GL/consolidation proof,
//!   MRP/APS summary, SAP audit counts, compliance validation counts, ECO blast-radius summary,
//!   and live read-only `homesodamachine` reconciliation when detected.
//! - `erp.ledger`: live `StockLedger::project` balances, special stock buckets, FIFO layers, and
//!   exact `0.00` subledger-to-GL reconciliation per company.
//! - `erp.mrp`: live `bomcad_mrp::run_mrp` time-phased `MD04` rows, exceptions, planned orders,
//!   and `schedule_finite_capacity` APS work-center loads.
//! - `erp.families`: live `VT-MCR` & `HSM-CFG` product family characteristic domains and presets.
//! - `erp.configure`: live `bomcad-configurator` constraint solver + parametric 3D scene builder +
//!   real `bomcad-fit` clearance/interference verification, writing the generated `.mesh` into the
//!   engine cache directory for direct rendering on the Mac Metal 3D stage.
//! - `erp.audit`: live SAP S/4HANA + SAP B1 shadow-diff anomaly audit and live statutory compliance
//!   artifact validation (`xmllint` SAT CFDI 4.0 XSD + RSA-SHA256, OASIS UBL 2.1 XSD + EN 16931
//!   Schematron, GoBD DTD, US sales tax).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
use std::time::Instant;

use bomcad_compliance::{
    DeEuCompliancePack, MxCfdiPack, NexusConfig, UsSalesTaxArtifact, UsSalesTaxPack,
    UsSalesTaxReturn,
};
use bomcad_configurator::{
    Characteristic, CharacteristicDef, CharacteristicValue, ConfigurationInput,
    ConfigurationSolver, ConfiguratorError, ConfiguredQuoteEngine, ParametricGeometryBuilder,
    ProductModel, QuoteStatus, soda_dispenser_family, volttrack_family,
};
use bomcad_ecm::{BlastRadiusReport, Eco};
use bomcad_erp_core::{
    CompanyCode, CompanyProfile, ComplianceArtifact, CompliancePack, Currency, ErpOrigin,
    EventEnvelope, EventFilter, EventStore, FxRate, FxTable, InMemoryEventStore, JournalEntry,
    JsonlSqliteStore, PartId, PlantId, PlantProfile, SqliteWalServerStore, ValidationReport,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{InventoryReconciliation, StockBucket, StockLedger};
use bomcad_mrp::{
    ApsConfig, ApsSchedule, MrpExceptionKind, MrpInput, MrpOutput, PlannedOrderKind, run_mrp,
    schedule_finite_capacity,
};
use bomcad_ops::{Routing, WorkCenter, WorkOrder};
use bomcad_procure::{HsmReconciliationReport, reconcile_homesodamachine};
use bomcad_sap_bridge::{
    AuditSummary, B1Extract, FederationAuditReport, RescueTransferPlan, S4Extract,
    SapLandscapeSnapshot, ShadowAnomaly, ShadowAuditResult, run_shadow_audit,
};
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

type Answer = Result<Value, (&'static str, String)>;

const DEFAULT_HSM_PATH: &str = "/Users/derekbredensteiner/Developer/homesodamachine";

pub(crate) struct Erp {
    cache_dir: PathBuf,
    hsm_cache: Mutex<BTreeMap<PathBuf, HsmReconciliationReport>>,
}

impl Erp {
    pub(crate) fn new(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            hsm_cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// Answers `erp.*` requests before `Service::call`; returns `None` for any other op.
    pub(crate) fn answer(&self, request: &str) -> Option<String> {
        if !request.contains("erp.") {
            return None;
        }
        let parsed: Value = serde_json::from_str(request).ok()?;
        let fields = parsed.as_object()?;
        let op = fields.get("op")?.as_str()?;
        if !op.starts_with("erp.") {
            return None;
        }
        let started = Instant::now();
        let answer = match op {
            "erp.overview" => self.overview(fields),
            "erp.ledger" => self.ledger(fields),
            "erp.mrp" => self.mrp(fields),
            "erp.families" => self.families(fields),
            "erp.configure" => self.configure(fields),
            "erp.audit" => self.audit(fields),
            other => Err(("unsupported", format!("no op named {other:?}"))),
        };
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        Some(
            match answer {
                Ok(result) => json!({ "ok": true, "elapsed_ms": elapsed_ms, "result": result }),
                Err((code, message)) => {
                    json!({ "ok": false, "elapsed_ms": elapsed_ms, "error": { "code": code, "message": message } })
                }
            }
            .to_string(),
        )
    }

    // ------------------------------------------------------------------------
    // erp.overview
    // ------------------------------------------------------------------------

    fn overview(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "erp.overview",
            fields,
            &["workspace", "company", "refresh", "include_hsm"],
        )?;
        let ws_path = required_workspace(fields, "erp.overview")?;
        let company_filter = optional_text(fields, "company")?;
        let refresh = optional_bool(fields, "refresh")?.unwrap_or(false);
        let include_hsm = optional_bool(fields, "include_hsm")?.unwrap_or(true);

        let ctx = self.open_workspace(&ws_path, refresh, include_hsm)?;
        let events = ctx
            .store
            .query(&EventFilter::default())
            .map_err(|e| ("internal", format!("failed to query event store: {e}")))?;
        let event_count = events.len();

        let company_codes = ctx.resolved_companies(&events, company_filter);
        let mut company_rows = Vec::with_capacity(company_codes.len());
        let mut stock_by_currency: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut all_ledgers_reconciled = true;

        for code in &company_codes {
            let profile = ctx.company_profile(code);
            let ledger = project_company_ledger(code, &events)
                .map_err(|e| ("internal", format!("failed to project stock ledger for {code}: {e}")))?;
            let rec = ledger.reconcile();
            if !rec.is_reconciled || !rec.difference.is_zero() {
                all_ledgers_reconciled = false;
            }
            let ccy = profile
                .as_ref()
                .map(|p| p.functional_currency)
                .or_else(|| {
                    ledger
                        .positions()
                        .next()
                        .map(|p| p.currency)
                })
                .unwrap_or(Currency::USD);
            *stock_by_currency.entry(ccy.to_string()).or_insert(Decimal::ZERO) +=
                rec.subledger_total_value;
            let co_events = events.iter().filter(|ev| &ev.company == code).count();
            let active_positions = ledger.non_zero_positions().count();

            company_rows.push(json!({
                "code": code.as_str(),
                "legal_name": profile.as_ref().map(|p| p.legal_name.as_str()).unwrap_or(code.as_str()),
                "country_iso2": profile.as_ref().map(|p| p.country_iso2.as_str()).unwrap_or("US"),
                "functional_currency": ccy.as_str(),
                "erp_origin": profile
                    .as_ref()
                    .map(|p| erp_origin_label(p.erp_origin))
                    .unwrap_or("native"),
                "stock_value": decimal_2dp(rec.subledger_total_value),
                "gl_inventory_value": decimal_2dp(rec.gl_inventory_total),
                "gl_variance": decimal_2dp(rec.difference),
                "is_reconciled": rec.is_reconciled && rec.difference.is_zero(),
                "event_count": co_events,
                "active_positions": active_positions,
            }));
        }

        // Live multi-entity consolidation if journal entries exist.
        let consolidation = compute_live_consolidation(
            ctx.store.as_ref(),
            &events,
            &company_codes,
            &ctx.fx_table,
            ctx.fiscal_year,
        );

        // Live MRP summary if MRP input exists.
        let mrp_summary = compute_mrp_summary(
            ctx.mrp_input.as_ref(),
            &ctx.work_centers,
            &ctx.routings,
            &ctx.work_orders,
        );

        // Live SAP audit summary.
        let sap_audit = load_sap_audit(&ws_path, &ctx);
        let sap_summary = sap_audit.as_ref().map(|(src, s, _, _)| {
            json!({
                "source": src,
                "total_anomalies": s.total_anomalies,
                "critical_count": s.critical_count,
                "error_count": s.error_count,
                "warning_count": s.warning_count,
                "rescue_plan_count": s.rescue_plan_count,
                "total_rescued_qty": s.total_rescued_qty.to_string(),
                "by_category": s.by_category,
            })
        });

        // Live compliance artifact validation summary.
        let compliance_artifacts = validate_workspace_compliance(&ws_path, &ctx.state_compliance);
        let compliance_passed = compliance_artifacts.iter().filter(|a| a.valid).count();
        let compliance_failed = compliance_artifacts.len().saturating_sub(compliance_passed);
        let mut compliance_by_jurisdiction: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for art in &compliance_artifacts {
            let entry = compliance_by_jurisdiction
                .entry(art.jurisdiction.clone())
                .or_insert((0, 0));
            entry.0 += 1;
            if art.valid {
                entry.1 += 1;
            }
        }
        let compliance_jurisdictions: BTreeMap<String, Value> = compliance_by_jurisdiction
            .into_iter()
            .map(|(k, (total, passed))| (k, json!({ "total": total, "passed": passed })))
            .collect();

        // ECO blast-radius summary from live bomcad-ecm records.
        let eco_summary = json!({
            "total_ecos": ctx.ecos.len(),
            "blast_reports": ctx.eco_blast_reports.len(),
            "total_financial_impact": decimal_2dp(
                ctx.eco_blast_reports
                    .iter()
                    .fold(Decimal::ZERO, |acc, r| acc + r.financial_impact.total_financial_exposure)
            ),
        });

        let stock_valuation_by_currency: BTreeMap<String, String> = stock_by_currency
            .into_iter()
            .map(|(ccy, val)| (ccy, decimal_2dp(val)))
            .collect();

        let plants_json: Vec<Value> = ctx
            .plants
            .iter()
            .map(|p| {
                json!({
                    "id": p.id.as_str(),
                    "company": p.company.as_str(),
                    "name": p.name,
                    "city": p.city,
                    "country_iso2": p.country_iso2,
                })
            })
            .collect();

        let hsm_json = ctx.hsm_report.as_ref().map(hsm_summary_json);

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "workspace_name": ctx.workspace_name,
            "mode": ctx.mode,
            "fiscal_year": ctx.fiscal_year,
            "event_count": event_count,
            "companies": company_rows,
            "plants": plants_json,
            "stock_valuation_by_currency": stock_valuation_by_currency,
            "all_ledgers_reconciled": all_ledgers_reconciled,
            "consolidation": consolidation,
            "mrp": mrp_summary,
            "sap": sap_summary,
            "compliance": {
                "total": compliance_artifacts.len(),
                "passed": compliance_passed,
                "failed": compliance_failed,
                "by_jurisdiction": compliance_jurisdictions,
            },
            "ecm": eco_summary,
            "homesodamachine": hsm_json,
        }))
    }

    // ------------------------------------------------------------------------
    // erp.ledger
    // ------------------------------------------------------------------------

    fn ledger(&self, fields: &Map<String, Value>) -> Answer {
        allow("erp.ledger", fields, &["workspace", "company", "refresh"])?;
        let ws_path = required_workspace(fields, "erp.ledger")?;
        let company_filter = optional_text(fields, "company")?;
        let refresh = optional_bool(fields, "refresh")?.unwrap_or(false);

        let ctx = self.open_workspace(&ws_path, refresh, false)?;
        let events = ctx
            .store
            .query(&EventFilter::default())
            .map_err(|e| ("internal", format!("failed to query event store: {e}")))?;
        let company_codes = ctx.resolved_companies(&events, company_filter);

        let mut companies = Vec::with_capacity(company_codes.len());
        let mut all_reconciled = true;

        for code in &company_codes {
            let ledger = project_company_ledger(code, &events)
                .map_err(|e| ("internal", format!("failed to project stock ledger for {code}: {e}")))?;
            let rec = ledger.reconcile();
            let reconciled = rec.is_reconciled && rec.difference.is_zero();
            if !reconciled {
                all_reconciled = false;
            }

            let profile = ctx.company_profile(code);
            let currency = profile
                .as_ref()
                .map(|p| p.functional_currency)
                .or_else(|| ledger.positions().next().map(|p| p.currency))
                .unwrap_or(Currency::USD);

            let mut unrestricted_qty = Decimal::ZERO;
            let mut reserved_qty = Decimal::ZERO;
            let mut available_qty = Decimal::ZERO;
            let mut q_stock_qty = Decimal::ZERO;
            let mut quarantine_qty = Decimal::ZERO;
            let mut in_transit_qty = Decimal::ZERO;
            let mut blocked_qty = Decimal::ZERO;
            let mut part_ids: BTreeSet<PartId> = BTreeSet::new();
            let mut positions = Vec::new();

            for pos in ledger.non_zero_positions() {
                part_ids.insert(pos.key.part_id.clone());
                reserved_qty += pos.reserved;
                available_qty += pos.available();
                match &pos.key.bucket {
                    StockBucket::Unrestricted => unrestricted_qty += pos.on_hand,
                    StockBucket::ProjectQStock(_) => q_stock_qty += pos.on_hand,
                    StockBucket::Quarantine => quarantine_qty += pos.on_hand,
                    StockBucket::InTransit => in_transit_qty += pos.on_hand,
                    StockBucket::Blocked => blocked_qty += pos.on_hand,
                }
                positions.push(json!({
                    "part_id": pos.key.part_id.as_str(),
                    "plant": pos.key.plant.as_str(),
                    "storage_location": pos.key.storage_location.as_str(),
                    "bucket": pos.key.bucket.to_string(),
                    "wbs_id": pos.key.bucket.wbs_id().map(|w| w.as_str()),
                    "lot_id": pos.key.lot_id.as_ref().map(|l| l.as_str()),
                    "serial_no": pos.key.serial_no.as_ref().map(|s| s.as_str()),
                    "on_hand": pos.on_hand.normalize().to_string(),
                    "reserved": pos.reserved.normalize().to_string(),
                    "available": pos.available().normalize().to_string(),
                    "unit": pos.base_unit.to_string(),
                    "valuation_method": format!("{:?}", pos.valuation_method).to_ascii_lowercase(),
                    "total_value": decimal_2dp(pos.total_value()),
                    "average_unit_cost": pos.average_unit_cost().map(decimal_2dp),
                    "currency": pos.currency.as_str(),
                    "fifo_layers_count": pos.layers.len(),
                }));
            }

            let parts: Vec<Value> = part_ids
                .iter()
                .map(|part_id| {
                    let s = ledger.part_summary(part_id);
                    json!({
                        "part_id": s.part_id.as_str(),
                        "unit": s.base_unit.map(|u| u.to_string()).unwrap_or_else(|| "EA".into()),
                        "unrestricted": s.unrestricted.normalize().to_string(),
                        "reserved": s.reserved.normalize().to_string(),
                        "available": s.available.normalize().to_string(),
                        "q_stock": s.q_stock.normalize().to_string(),
                        "quarantine": s.quarantine.normalize().to_string(),
                        "in_transit": s.in_transit.normalize().to_string(),
                        "blocked": s.blocked.normalize().to_string(),
                        "total_on_hand": s.total_on_hand.normalize().to_string(),
                        "fifo_layer_value": decimal_2dp(s.fifo_layer_value),
                        "total_value": decimal_2dp(s.total_value),
                    })
                })
                .collect();

            companies.push(json!({
                "company": code.as_str(),
                "legal_name": profile.as_ref().map(|p| p.legal_name.as_str()).unwrap_or(code.as_str()),
                "currency": currency.as_str(),
                "journal_entry_count": ledger.journal_entries().len(),
                "reconciliation": reconciliation_json(&rec),
                "bucket_totals": {
                    "unrestricted_qty": unrestricted_qty.normalize().to_string(),
                    "reserved_qty": reserved_qty.normalize().to_string(),
                    "available_qty": available_qty.normalize().to_string(),
                    "q_stock_qty": q_stock_qty.normalize().to_string(),
                    "quarantine_qty": quarantine_qty.normalize().to_string(),
                    "in_transit_qty": in_transit_qty.normalize().to_string(),
                    "blocked_qty": blocked_qty.normalize().to_string(),
                },
                "parts": parts,
                "positions": positions,
            }));
        }

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "mode": ctx.mode,
            "event_count": events.len(),
            "all_reconciled": all_reconciled,
            "companies": companies,
        }))
    }

    // ------------------------------------------------------------------------
    // erp.mrp
    // ------------------------------------------------------------------------

    fn mrp(&self, fields: &Map<String, Value>) -> Answer {
        allow("erp.mrp", fields, &["workspace", "plant"])?;
        let ws_path = required_workspace(fields, "erp.mrp")?;
        let plant_filter = optional_text(fields, "plant")?;

        let ctx = self.open_workspace(&ws_path, false, false)?;
        let Some(mrp_input) = &ctx.mrp_input else {
            return Ok(json!({
                "workspace": ws_path.to_string_lossy(),
                "has_mrp_data": false,
                "planning_date": Utc::now().date_naive().to_string(),
                "total_planned_spend": "0.00",
                "planned_orders": [],
                "exceptions": [],
                "md04_lists": [],
                "work_center_loads": [],
                "aps_exceptions": [],
                "order_ctps": [],
            }));
        };

        let mrp_out = run_mrp(mrp_input)
            .map_err(|e| ("internal", format!("MRP engine failed: {e}")))?;

        let plant_match = |plant: &PlantId| -> bool {
            plant_filter.is_none_or(|p| plant.as_str().eq_ignore_ascii_case(p))
        };

        let planned_orders: Vec<Value> = mrp_out
            .planned_orders
            .iter()
            .filter(|o| plant_match(&o.plant))
            .map(|o| {
                let (kind, source_plant) = match &o.kind {
                    PlannedOrderKind::Make => ("make", None),
                    PlannedOrderKind::Buy => ("buy", None),
                    PlannedOrderKind::Transfer { source_plant } => {
                        ("transfer", Some(source_plant.as_str()))
                    }
                };
                json!({
                    "id": o.id,
                    "part_id": o.part_id.as_str(),
                    "plant": o.plant.as_str(),
                    "kind": kind,
                    "source_plant": source_plant,
                    "llc": o.llc,
                    "start_date": o.start_date.to_string(),
                    "due_date": o.due_date.to_string(),
                    "qty": o.qty.normalize().to_string(),
                    "estimated_cost": decimal_2dp(o.estimated_cost),
                })
            })
            .collect();

        let md04_lists: Vec<Value> = mrp_out
            .md04
            .values()
            .filter(|list| plant_match(&list.plant))
            .map(|list| {
                let rows: Vec<Value> = list
                    .rows
                    .iter()
                    .map(|r| {
                        json!({
                            "date": r.date.to_string(),
                            "kind": md04_kind_label(&r.kind),
                            "reference_id": r.reference_id,
                            "change_qty": r.change_qty.normalize().to_string(),
                            "available_qty": r.available_qty.normalize().to_string(),
                            "exception_kinds": r
                                .exception_kinds
                                .iter()
                                .map(|k| mrp_exception_label(*k))
                                .collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                json!({
                    "part_id": list.part_id.as_str(),
                    "plant": list.plant.as_str(),
                    "llc": list.llc,
                    "safety_stock": list.safety_stock.normalize().to_string(),
                    "rows": rows,
                })
            })
            .collect();

        let allowed_parts: BTreeSet<&str> = mrp_out
            .md04
            .values()
            .filter(|l| plant_match(&l.plant))
            .map(|l| l.part_id.as_str())
            .collect();

        let exceptions: Vec<Value> = mrp_out
            .exceptions
            .iter()
            .filter(|ex| plant_filter.is_none() || allowed_parts.contains(ex.part_id.as_str()))
            .map(|ex| {
                json!({
                    "part_id": ex.part_id.as_str(),
                    "kind": mrp_exception_label(ex.kind),
                    "reference_id": ex.reference_id,
                    "date": ex.date.to_string(),
                    "recommended_date": ex.recommended_date.map(|d| d.to_string()),
                    "qty": ex.qty.normalize().to_string(),
                    "message": ex.message,
                })
            })
            .collect();

        // Live Finite-Capacity APS scheduling across work centers.
        let aps = run_aps_if_configured(&mrp_out, &ctx.work_centers, &ctx.routings, &ctx.work_orders);
        let wc_meta: BTreeMap<&str, &WorkCenter> = ctx
            .work_centers
            .iter()
            .map(|wc| (wc.id.as_str(), wc))
            .collect();

        let (work_center_loads, aps_exceptions, order_ctps) = match aps {
            Some(schedule) => {
                let loads: Vec<Value> = schedule
                    .work_center_loads
                    .values()
                    .filter(|load| {
                        plant_filter.is_none()
                            || wc_meta
                                .get(load.work_center_id.as_str())
                                .is_some_and(|wc| plant_match(&wc.plant))
                    })
                    .map(|load| {
                        let meta = wc_meta.get(load.work_center_id.as_str());
                        let daily: Vec<Value> = load
                            .daily_buckets
                            .iter()
                            .map(|b| {
                                json!({
                                    "date": b.date.to_string(),
                                    "capacity_minutes": b.capacity_minutes,
                                    "finite_loaded_minutes": decimal_1dp(b.finite_loaded_minutes),
                                    "unconstrained_loaded_minutes": decimal_1dp(b.unconstrained_loaded_minutes),
                                    "finite_load_pct": decimal_1dp(b.finite_load_pct),
                                    "overloaded": b.overloaded,
                                })
                            })
                            .collect();
                        json!({
                            "work_center_id": load.work_center_id.as_str(),
                            "name": meta.map(|m| m.name.as_str()).unwrap_or(load.work_center_id.as_str()),
                            "plant": meta.map(|m| m.plant.as_str()).unwrap_or(""),
                            "peak_finite_load_pct": decimal_1dp(load.peak_finite_load_pct),
                            "peak_unconstrained_load_pct": decimal_1dp(load.peak_unconstrained_load_pct),
                            "avg_finite_utilization_pct": decimal_1dp(load.avg_finite_utilization_pct),
                            "overloaded_days": load.overloaded_days,
                            "daily_buckets": daily,
                        })
                    })
                    .collect();

                let exs: Vec<Value> = schedule
                    .exceptions
                    .iter()
                    .map(|ex| {
                        json!({
                            "kind": format!("{:?}", ex.kind).to_ascii_lowercase(),
                            "work_center_id": ex.work_center_id.as_ref().map(|w| w.as_str()),
                            "order_id": ex.order_id,
                            "date": ex.date.to_string(),
                            "load_pct": decimal_1dp(ex.load_pct),
                            "message": ex.message,
                        })
                    })
                    .collect();

                let ctps: Vec<Value> = schedule
                    .order_ctps
                    .values()
                    .map(|c| {
                        json!({
                            "order_id": c.order_id,
                            "is_firm_work_order": c.is_firm_work_order,
                            "part_id": c.part_id.as_str(),
                            "requested_due_date": c.requested_due_date.to_string(),
                            "finite_start_date": c.finite_start_date.to_string(),
                            "ctp_date": c.ctp_date.to_string(),
                            "on_time": c.on_time,
                            "delay_days": c.delay_days,
                            "bottleneck_work_center": c.bottleneck_work_center.as_ref().map(|w| w.as_str()),
                        })
                    })
                    .collect();
                (loads, exs, ctps)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        };

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "has_mrp_data": true,
            "planning_date": mrp_out.planning_date.to_string(),
            "total_planned_spend": decimal_2dp(mrp_out.total_planned_spend),
            "planned_orders": planned_orders,
            "exceptions": exceptions,
            "md04_lists": md04_lists,
            "work_center_loads": work_center_loads,
            "aps_exceptions": aps_exceptions,
            "order_ctps": order_ctps,
        }))
    }

    // ------------------------------------------------------------------------
    // erp.families
    // ------------------------------------------------------------------------

    fn families(&self, fields: &Map<String, Value>) -> Answer {
        allow("erp.families", fields, &[])?;
        let (vt_model, _) = volttrack_family();
        let (hsm_model, _) = soda_dispenser_family();

        let vt_presets = vec![
            json!({
                "id": "vt-verified",
                "label": "Standard 600mm Reel (Verified)",
                "selections": {
                    "drum_diameter_mm": 600,
                    "motor_frame": "IEC100",
                    "bracket_profile": "Standard",
                    "travel_length_m": 80,
                    "voltage": "400V",
                    "slip_ring_poles": 8,
                    "atex_zone": "None"
                }
            }),
            json!({
                "id": "vt-clash",
                "label": "400mm Drum + IEC132 + Compact (3D Clash)",
                "selections": {
                    "drum_diameter_mm": 400,
                    "motor_frame": "IEC132",
                    "bracket_profile": "Compact",
                    "travel_length_m": 50,
                    "voltage": "400V",
                    "slip_ring_poles": 8,
                    "atex_zone": "None"
                }
            }),
        ];

        let hsm_presets = vec![
            json!({
                "id": "hsm-verified",
                "label": "4-Flavor Integrated 360mm (Verified)",
                "selections": {
                    "flavors": 4,
                    "carbonator": "Integrated",
                    "chassis_depth_mm": 360,
                    "voltage": "120V",
                    "finish": "BrushedSteel"
                }
            }),
            json!({
                "id": "hsm-clash",
                "label": "4-Flavor Integrated 280mm (3D Clash)",
                "selections": {
                    "flavors": 4,
                    "carbonator": "Integrated",
                    "chassis_depth_mm": 280,
                    "voltage": "120V",
                    "finish": "MatteBlack"
                }
            }),
        ];

        Ok(json!({
            "families": [
                family_summary_json(&vt_model, vt_presets),
                family_summary_json(&hsm_model, hsm_presets),
            ]
        }))
    }

    // ------------------------------------------------------------------------
    // erp.configure
    // ------------------------------------------------------------------------

    fn configure(&self, fields: &Map<String, Value>) -> Answer {
        allow("erp.configure", fields, &["family_id", "selections", "workspace"])?;
        let family_id = required_text(fields, "family_id", "erp.configure")?;
        let selections_obj = fields
            .get("selections")
            .and_then(Value::as_object)
            .ok_or(("bad_request", "erp.configure needs selections as a JSON object".to_owned()))?;

        let (model, builder): (ProductModel, Box<dyn ParametricGeometryBuilder>) =
            match family_id.trim().to_ascii_uppercase().as_str() {
                "VT-MCR" => {
                    let (m, b) = volttrack_family();
                    (m, Box::new(b))
                }
                "HSM-CFG" => {
                    let (m, b) = soda_dispenser_family();
                    (m, Box::new(b))
                }
                other => {
                    return Err((
                        "not_found",
                        format!("unknown configurator family {other:?}; expected \"VT-MCR\" or \"HSM-CFG\""),
                    ));
                }
            };

        let input = parse_configuration_input(&model, selections_obj)?;
        let quote_engine = ConfiguredQuoteEngine::new();

        match quote_engine.configure_and_verify(&model, builder.as_ref(), &input) {
            Ok(quote) => {
                // Write the generated 3D .mesh scene to the engine cache so the Mac app can open
                // it straight onto the Metal 3D stage (even under App Sandbox).
                let cpq_dir = self.cache_dir.join("cpq");
                fs::create_dir_all(&cpq_dir)
                    .map_err(|e| ("internal", format!("could not create CPQ mesh cache dir: {e}")))?;
                let short_digest = &quote.scene.digest[..quote.scene.digest.len().min(12)];
                let mesh_filename = format!(
                    "{}-{}.mesh",
                    model.family_code.to_ascii_lowercase(),
                    short_digest
                );
                let mesh_path = cpq_dir.join(mesh_filename);
                quote
                    .write_mesh_file(&mesh_path)
                    .map_err(|e| ("internal", format!("failed to write configured .mesh: {e}")))?;

                let status_str = match quote.status {
                    QuoteStatus::Verified => "verified",
                    QuoteStatus::BlockedByGeometry => "blocked_by_geometry",
                };

                let min_clearance_mm = quote
                    .fit_results
                    .iter()
                    .map(|f| f.gap_mm)
                    .fold(f64::INFINITY, f64::min);
                let min_clearance_mm = if min_clearance_mm.is_finite() {
                    Some((min_clearance_mm * 1000.0).round() / 1000.0)
                } else {
                    None
                };
                let max_interference_mm3 = quote
                    .fit_results
                    .iter()
                    .map(|f| f.interference_mm3)
                    .fold(0.0_f64, f64::max);

                let solved_selections: Map<String, Value> = quote
                    .configuration
                    .values
                    .iter()
                    .map(|(k, v)| (k.clone(), char_value_to_json(v)))
                    .collect();

                let bom_lines: Vec<Value> = quote
                    .manufacturing
                    .bom
                    .lines
                    .iter()
                    .map(|line| {
                        json!({
                            "item_no": line.item_no,
                            "part_id": line.part_id.as_str(),
                            "description": line.description,
                            "category": line.category,
                            "qty": line.qty.value.normalize().to_string(),
                            "unit": line.qty.unit.to_string(),
                            "unit_cost": decimal_2dp(line.unit_cost.amount),
                            "extended_cost": decimal_2dp(line.extended_cost.amount),
                            "currency": line.extended_cost.currency.as_str(),
                            "lead_time_days": line.lead_time_days,
                            "solid_name": line.solid_name,
                        })
                    })
                    .collect();

                let routing_ops: Vec<Value> = quote
                    .manufacturing
                    .routing
                    .operations
                    .iter()
                    .map(|op| {
                        json!({
                            "seq": op.seq,
                            "work_center_id": op.work_center_id.as_str(),
                            "description": op.description,
                            "setup_minutes": op.setup_minutes.normalize().to_string(),
                            "run_minutes": op.run_minutes_per_unit.normalize().to_string(),
                            "queue_minutes": op.queue_minutes.normalize().to_string(),
                        })
                    })
                    .collect();

                let pricing = &quote.manufacturing.pricing;
                let breakdown: Vec<Value> = pricing
                    .breakdown
                    .iter()
                    .map(|b| {
                        json!({
                            "rule_id": b.rule_id,
                            "description": b.description,
                            "amount": decimal_2dp(b.amount.amount),
                            "currency": b.amount.currency.as_str(),
                        })
                    })
                    .collect();

                let solid_names: Vec<&str> = quote
                    .scene
                    .solids
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect();

                Ok(json!({
                    "quote_id": quote.quote_id.to_string(),
                    "family_id": model.family_code,
                    "family_name": model.name,
                    "status": status_str,
                    "selections": solved_selections,
                    "propagated": quote.configuration.propagated,
                    "defaulted": quote.configuration.defaulted,
                    "min_clearance_mm": min_clearance_mm,
                    "max_interference_mm3": (max_interference_mm3 * 100.0).round() / 100.0,
                    "fit_results": quote.fit_results,
                    "violations": quote.violations,
                    "constraint_violations": [],
                    "bom": bom_lines,
                    "routing": routing_ops,
                    "currency": pricing.currency.as_str(),
                    "material_cost": decimal_2dp(pricing.material_cost.amount),
                    "labor_cost": decimal_2dp(pricing.labor_cost.amount),
                    "machine_cost": decimal_2dp(pricing.machine_cost.amount),
                    "conversion_cost": decimal_2dp(pricing.conversion_cost.amount),
                    "unit_cost": decimal_2dp(pricing.total_cost.amount),
                    "selling_price": decimal_2dp(pricing.list_price.amount),
                    "gross_margin": decimal_2dp(pricing.gross_margin.amount),
                    "margin_pct": decimal_1dp(pricing.margin_percent),
                    "price_breakdown": breakdown,
                    "shop_lead_days": quote.manufacturing.shop_lead_days,
                    "procurement_lead_days": quote.manufacturing.bom.max_procurement_lead_days,
                    "lead_days": quote.manufacturing.total_lead_days,
                    "mesh_path": mesh_path.to_string_lossy(),
                    "mesh_digest": quote.scene.digest,
                    "solid_names": solid_names,
                }))
            }
            Err(ConfiguratorError::ConstraintConflict(violations)) => {
                let solved_inputs: Map<String, Value> = input
                    .values
                    .iter()
                    .map(|(k, v)| (k.clone(), char_value_to_json(v)))
                    .collect();
                let available: BTreeMap<String, Value> = model
                    .characteristics
                    .iter()
                    .filter_map(|c| {
                        ConfigurationSolver::available_options(&model, &input, &c.name)
                            .ok()
                            .and_then(|dom| serde_json::to_value(dom).ok())
                            .map(|val| (c.name.clone(), val))
                    })
                    .collect();
                Ok(json!({
                    "quote_id": "",
                    "family_id": model.family_code,
                    "family_name": model.name,
                    "status": "invalid_constraints",
                    "selections": solved_inputs,
                    "propagated": [],
                    "defaulted": [],
                    "min_clearance_mm": null,
                    "max_interference_mm3": 0.0,
                    "fit_results": [],
                    "violations": [],
                    "constraint_violations": violations,
                    "available_domains": available,
                    "bom": [],
                    "routing": [],
                    "currency": model.pricing.currency.as_str(),
                    "material_cost": "0.00",
                    "labor_cost": "0.00",
                    "machine_cost": "0.00",
                    "conversion_cost": "0.00",
                    "unit_cost": "0.00",
                    "selling_price": "0.00",
                    "gross_margin": "0.00",
                    "margin_pct": "0.0",
                    "price_breakdown": [],
                    "shop_lead_days": 0,
                    "procurement_lead_days": 0,
                    "lead_days": 0,
                    "mesh_path": null,
                    "mesh_digest": null,
                    "solid_names": [],
                }))
            }
            Err(ConfiguratorError::DomainViolation {
                characteristic,
                value,
                reason,
            }) => Err((
                "bad_request",
                format!("invalid selection for '{characteristic}' = '{value}': {reason}"),
            )),
            Err(ConfiguratorError::UnknownCharacteristic(ch, fam)) => Err((
                "bad_request",
                format!("unknown characteristic '{ch}' for product family '{fam}'"),
            )),
            Err(ConfiguratorError::IncompleteConfiguration(missing)) => Err((
                "bad_request",
                format!("missing required characteristic(s): {}", missing.join(", ")),
            )),
            Err(other) => Err(("internal", format!("configurator failed: {other}"))),
        }
    }

    // ------------------------------------------------------------------------
    // erp.audit
    // ------------------------------------------------------------------------

    fn audit(&self, fields: &Map<String, Value>) -> Answer {
        allow("erp.audit", fields, &["workspace"])?;
        let ws_path = required_workspace(fields, "erp.audit")?;
        let ctx = self.open_workspace(&ws_path, false, false)?;

        let (sap_source, sap_summary, sap_anomalies, sap_rescue_plans) =
            match load_sap_audit(&ws_path, &ctx) {
                Some((src, summary, anomalies, plans)) => (src, summary, anomalies, plans),
                None => (
                    "none".to_string(),
                    AuditSummary::default(),
                    Vec::new(),
                    Vec::new(),
                ),
            };

        let anomalies_json: Vec<Value> = sap_anomalies
            .iter()
            .map(|a| {
                json!({
                    "code": a.code,
                    "severity": format!("{:?}", a.severity).to_ascii_lowercase(),
                    "category": anomaly_category_label(a.category),
                    "entities": a.entities.iter().map(|e| e.as_str()).collect::<Vec<_>>(),
                    "record_id": a.record_id,
                    "description": a.description,
                    "remediation": a.remediation,
                    "has_rescue_plan": a.rescue_plan.is_some(),
                    "rescue_plan": a.rescue_plan,
                })
            })
            .collect();

        let compliance_artifacts = validate_workspace_compliance(&ws_path, &ctx.state_compliance);
        let passed_count = compliance_artifacts.iter().filter(|a| a.valid).count();
        let failed_count = compliance_artifacts.len().saturating_sub(passed_count);

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "sap": {
                "source": sap_source,
                "summary": {
                    "total_anomalies": sap_summary.total_anomalies,
                    "critical_count": sap_summary.critical_count,
                    "error_count": sap_summary.error_count,
                    "warning_count": sap_summary.warning_count,
                    "rescue_plan_count": sap_summary.rescue_plan_count,
                    "total_rescued_qty": sap_summary.total_rescued_qty.normalize().to_string(),
                    "by_category": sap_summary.by_category,
                },
                "anomalies": anomalies_json,
                "rescue_plans": sap_rescue_plans,
            },
            "compliance": {
                "total_count": compliance_artifacts.len(),
                "passed_count": passed_count,
                "failed_count": failed_count,
                "artifacts": compliance_artifacts,
            }
        }))
    }

    // ------------------------------------------------------------------------
    // Workspace Opening & Hydration
    // ------------------------------------------------------------------------

    fn open_workspace(
        &self,
        ws_path: &Path,
        refresh: bool,
        include_hsm: bool,
    ) -> Result<WorkspaceContext, (&'static str, String)> {
        if !ws_path.exists() {
            return Err((
                "not_found",
                format!("workspace path does not exist: {}", ws_path.display()),
            ));
        }

        let canonical = ws_path.canonicalize().unwrap_or_else(|_| ws_path.to_path_buf());
        let folder_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Workspace")
            .to_owned();

        // Check if this folder (or its parent) is a homesodamachine ledger repository.
        let direct_hsm_root = detect_hsm_root(&canonical);

        // Load optional state/erp_state.json without failing on extra/unknown fields.
        let state_path = canonical.join("state").join("erp_state.json");
        let state_json: Option<Value> = if state_path.is_file() {
            fs::read_to_string(&state_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        } else {
            None
        };

        let server_db = canonical.join("server.sqlite");
        let tier1_events_dir = canonical.join("ledger").join("events");

        let (mode, store, hsm_report): (
            String,
            Box<dyn EventStore>,
            Option<HsmReconciliationReport>,
        ) = if server_db.is_file() {
            let s = SqliteWalServerStore::open(&server_db)
                .map_err(|e| ("internal", format!("failed to open server.sqlite: {e}")))?;
            let hsm = self.maybe_reconcile_hsm(
                None,
                state_json.as_ref(),
                include_hsm,
                refresh,
            );
            ("enterprise_server".into(), Box::new(s), hsm)
        } else if tier1_events_dir.is_dir() {
            let s = JsonlSqliteStore::open(&canonical)
                .map_err(|e| ("internal", format!("failed to open Tier 1 JsonlSqliteStore: {e}")))?;
            let hsm = self.maybe_reconcile_hsm(
                None,
                state_json.as_ref(),
                include_hsm,
                refresh,
            );
            ("tier1_jsonl".into(), Box::new(s), hsm)
        } else if let Some(hsm_root) = direct_hsm_root {
            let report = self
                .reconcile_hsm_cached(&hsm_root, refresh)
                .map_err(|e| ("internal", format!("homesodamachine reconciliation failed: {e}")))?;
            let store_dir = PathBuf::from(&report.store_dir);
            let s: Box<dyn EventStore> = match JsonlSqliteStore::open(&store_dir) {
                Ok(js) => Box::new(js),
                Err(_) => Box::new(InMemoryEventStore::new()),
            };
            ("homesodamachine".into(), s, Some(report))
        } else {
            let hsm = self.maybe_reconcile_hsm(
                None,
                state_json.as_ref(),
                include_hsm,
                refresh,
            );
            (
                "project_cad".into(),
                Box::new(InMemoryEventStore::new()),
                hsm,
            )
        };

        let workspace_name = state_json
            .as_ref()
            .and_then(|v| v.get("workspace_name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(folder_name);

        let fiscal_year = state_json
            .as_ref()
            .and_then(|v| v.get("fiscal_year"))
            .and_then(Value::as_i64)
            .map(|y| y as i32)
            .unwrap_or_else(|| Utc::now().year());

        let companies: Vec<CompanyProfile> = extract_state_field(state_json.as_ref(), "companies")
            .unwrap_or_default();
        let plants: Vec<PlantProfile> = extract_state_field(state_json.as_ref(), "plants")
            .unwrap_or_default();
        let fx_table: FxTable = parse_state_fx_table(state_json.as_ref());
        let mrp_input: Option<MrpInput> = extract_state_field(state_json.as_ref(), "mrp_input");
        let work_centers: Vec<WorkCenter> =
            extract_state_field(state_json.as_ref(), "work_centers").unwrap_or_default();
        let routings: Vec<Routing> =
            extract_state_field(state_json.as_ref(), "routings").unwrap_or_default();
        let work_orders: Vec<WorkOrder> =
            extract_state_field(state_json.as_ref(), "work_orders").unwrap_or_default();
        let ecos: Vec<Eco> = extract_state_field(state_json.as_ref(), "ecos").unwrap_or_default();
        let eco_blast_reports: Vec<BlastRadiusReport> =
            extract_state_field(state_json.as_ref(), "eco_blast_reports").unwrap_or_default();
        let state_sap_audit = state_json
            .as_ref()
            .and_then(|v| v.get("sap_audit").or_else(|| v.get("sap_audit_report")))
            .cloned();
        let state_compliance: Vec<StateComplianceRecord> =
            extract_state_field(state_json.as_ref(), "compliance_records").unwrap_or_default();

        Ok(WorkspaceContext {
            workspace_name,
            mode,
            fiscal_year,
            store,
            companies,
            plants,
            fx_table,
            mrp_input,
            work_centers,
            routings,
            work_orders,
            ecos,
            eco_blast_reports,
            state_sap_audit,
            state_compliance,
            hsm_report,
        })
    }

    fn maybe_reconcile_hsm(
        &self,
        explicit_root: Option<&Path>,
        state_json: Option<&Value>,
        include_hsm: bool,
        refresh: bool,
    ) -> Option<HsmReconciliationReport> {
        if !include_hsm {
            return None;
        }
        // Prefer an already embedded report if present and not forcing refresh.
        if !refresh
            && let Some(state) = state_json
            && let Some(val) = state
                .get("hsm_reconciliation_opt")
                .or_else(|| state.get("hsm_reconciliation"))
            && let Ok(report) = serde_json::from_value::<HsmReconciliationReport>(val.clone())
        {
            return Some(report);
        }
        let candidate = explicit_root
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_HSM_PATH));
        if detect_hsm_root(&candidate).is_some() {
            return self.reconcile_hsm_cached(&candidate, refresh).ok();
        }
        None
    }

    fn reconcile_hsm_cached(
        &self,
        hsm_root: &Path,
        refresh: bool,
    ) -> Result<HsmReconciliationReport, String> {
        let canonical = hsm_root
            .canonicalize()
            .unwrap_or_else(|_| hsm_root.to_path_buf());
        if !refresh
            && let Ok(guard) = self.hsm_cache.lock()
            && let Some(cached) = guard.get(&canonical)
        {
            return Ok(cached.clone());
        }
        let hash = short_sha256(canonical.to_string_lossy().as_bytes());
        let store_dir = self.cache_dir.join("hsm-reconcile").join(hash);
        if refresh && store_dir.exists() {
            let _ = fs::remove_dir_all(&store_dir);
        }
        fs::create_dir_all(&store_dir)
            .map_err(|e| format!("could not create HSM reconciliation store dir: {e}"))?;
        let report = reconcile_homesodamachine(&canonical, &store_dir)
            .map_err(|e| e.to_string())?;
        if let Ok(mut guard) = self.hsm_cache.lock() {
            guard.insert(canonical, report.clone());
        }
        Ok(report)
    }
}

struct WorkspaceContext {
    workspace_name: String,
    mode: String,
    fiscal_year: i32,
    store: Box<dyn EventStore>,
    companies: Vec<CompanyProfile>,
    plants: Vec<PlantProfile>,
    fx_table: FxTable,
    mrp_input: Option<MrpInput>,
    work_centers: Vec<WorkCenter>,
    routings: Vec<Routing>,
    work_orders: Vec<WorkOrder>,
    ecos: Vec<Eco>,
    eco_blast_reports: Vec<BlastRadiusReport>,
    state_sap_audit: Option<Value>,
    state_compliance: Vec<StateComplianceRecord>,
    hsm_report: Option<HsmReconciliationReport>,
}

impl WorkspaceContext {
    fn resolved_companies(
        &self,
        events: &[EventEnvelope],
        filter: Option<&str>,
    ) -> Vec<CompanyCode> {
        let mut codes: BTreeSet<CompanyCode> = BTreeSet::new();
        for c in &self.companies {
            codes.insert(c.code.clone());
        }
        for ev in events {
            codes.insert(ev.company.clone());
        }
        if let Some(f) = filter {
            codes
                .into_iter()
                .filter(|c| c.as_str().eq_ignore_ascii_case(f))
                .collect()
        } else {
            codes.into_iter().collect()
        }
    }

    fn company_profile(&self, code: &CompanyCode) -> Option<&CompanyProfile> {
        self.companies.iter().find(|c| &c.code == code)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StateComplianceRecord {
    #[serde(default)]
    id: String,
    #[serde(default)]
    jurisdiction: String,
    #[serde(default)]
    format: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    invoice_id: String,
    #[serde(default)]
    company: String,
    #[serde(default)]
    fiscal_uuid: Option<String>,
    #[serde(default)]
    valid: bool,
    #[serde(default)]
    validator: String,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
    #[serde(default)]
    summary: String,
}

#[derive(Debug, Clone, Serialize)]
struct VerifiedComplianceArtifact {
    id: String,
    jurisdiction: String,
    format: String,
    filename: String,
    path: Option<String>,
    company: String,
    invoice_id: String,
    fiscal_uuid: Option<String>,
    valid: bool,
    validator: String,
    errors: Vec<String>,
    warnings: Vec<String>,
    summary: String,
}

// ============================================================================
// Live Consolidation, MRP/APS, SAP Audit, and Compliance Helpers
// ============================================================================

fn compute_live_consolidation(
    store: &dyn EventStore,
    events: &[EventEnvelope],
    companies: &[CompanyCode],
    fx_table: &FxTable,
    fiscal_year: i32,
) -> Option<Value> {
    if companies.is_empty() {
        return None;
    }
    let mut min_date: Option<NaiveDate> = None;
    let mut max_date: Option<NaiveDate> = None;
    let mut companies_with_journals: BTreeSet<CompanyCode> = BTreeSet::new();

    for ev in events {
        if ev.aggregate_type == "journal"
            && (ev.event_type == "journal.posted" || ev.event_type == "journal.reversed")
            && let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone())
        {
            companies_with_journals.insert(ev.company.clone());
            min_date = Some(min_date.map_or(je.posting_date, |d| d.min(je.posting_date)));
            max_date = Some(max_date.map_or(je.posting_date, |d| d.max(je.posting_date)));
        }
    }

    let active_companies: Vec<CompanyCode> = companies
        .iter()
        .filter(|c| companies_with_journals.contains(*c))
        .cloned()
        .collect();
    if active_companies.is_empty() {
        return None;
    }

    let from = min_date
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(fiscal_year, 1, 1).unwrap_or(NaiveDate::MIN));
    let to = max_date
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(fiscal_year, 12, 31).unwrap_or(from));

    let engine = FinanceEngine::new("bomcad-ffi");
    let report = engine
        .consolidate_group(store, &active_companies, Currency::USD, fx_table, from, to)
        .ok()?;

    let entities: Vec<Value> = report
        .entities
        .iter()
        .map(|e| {
            json!({
                "company": e.company.as_str(),
                "functional_currency": e.functional_currency.as_str(),
                "average_fx_rate": e.average_fx_rate.normalize().to_string(),
                "closing_fx_rate": e.closing_fx_rate.normalize().to_string(),
                "translated_net_income": decimal_2dp(e.translated_net_income),
                "translated_assets": decimal_2dp(e.translated_assets),
                "translated_liabilities": decimal_2dp(e.translated_liabilities),
                "cta_adjustment": decimal_2dp(e.cta_adjustment),
            })
        })
        .collect();

    Some(json!({
        "reporting_currency": report.reporting_currency.as_str(),
        "from": report.from.to_string(),
        "to": report.to.to_string(),
        "is_balanced": report.balance_sheet.is_balanced && report.balance_sheet.balance_difference.is_zero(),
        "balance_difference": decimal_2dp(report.balance_sheet.balance_difference),
        "total_revenue": decimal_2dp(report.income_statement.statement.total_revenue),
        "net_income": decimal_2dp(report.income_statement.statement.net_income),
        "total_assets": decimal_2dp(report.balance_sheet.total_assets),
        "total_liabilities": decimal_2dp(report.balance_sheet.total_liabilities),
        "total_equity": decimal_2dp(report.balance_sheet.total_equity),
        "cta_total": decimal_2dp(report.balance_sheet.cta_total),
        "eliminations_count": report.eliminations.len(),
        "unmatched_intercompany_count": report.unmatched_intercompany.len(),
        "entities": entities,
    }))
}

fn compute_mrp_summary(
    mrp_input: Option<&MrpInput>,
    work_centers: &[WorkCenter],
    routings: &[Routing],
    work_orders: &[WorkOrder],
) -> Option<Value> {
    let input = mrp_input?;
    let out = run_mrp(input).ok()?;
    let mut expedite = 0usize;
    let mut defer = 0usize;
    let mut shortage = 0usize;
    let mut past_due = 0usize;
    for ex in &out.exceptions {
        match ex.kind {
            MrpExceptionKind::Expedite => expedite += 1,
            MrpExceptionKind::Defer => defer += 1,
            MrpExceptionKind::Shortage | MrpExceptionKind::SafetyStockBreach => shortage += 1,
            MrpExceptionKind::PastDue => past_due += 1,
            MrpExceptionKind::Cancel => {}
        }
    }
    let aps = run_aps_if_configured(&out, work_centers, routings, work_orders);
    let overloaded_work_centers = aps
        .as_ref()
        .map(|s| {
            s.work_center_loads
                .values()
                .filter(|w| w.overloaded_days > 0)
                .count()
        })
        .unwrap_or(0);

    Some(json!({
        "planning_date": out.planning_date.to_string(),
        "planned_orders_count": out.planned_orders.len(),
        "exceptions_count": out.exceptions.len(),
        "expedite_count": expedite,
        "defer_count": defer,
        "shortage_count": shortage,
        "past_due_count": past_due,
        "total_planned_spend": decimal_2dp(out.total_planned_spend),
        "overloaded_work_centers": overloaded_work_centers,
    }))
}

fn run_aps_if_configured(
    mrp_out: &MrpOutput,
    work_centers: &[WorkCenter],
    routings: &[Routing],
    work_orders: &[WorkOrder],
) -> Option<ApsSchedule> {
    if work_centers.is_empty() {
        return None;
    }
    let mut routing_map: BTreeMap<PartId, Routing> = BTreeMap::new();
    for r in routings {
        routing_map.insert(r.part_id.clone(), r.clone());
    }
    let config = ApsConfig::new(work_centers.to_vec(), routing_map, work_orders.to_vec());
    schedule_finite_capacity(
        mrp_out.planning_date,
        &config,
        &mrp_out.planned_orders,
        &mrp_out.pegging_links,
    )
    .ok()
}

fn load_sap_audit(
    ws_path: &Path,
    ctx: &WorkspaceContext,
) -> Option<(
    String,
    AuditSummary,
    Vec<ShadowAnomaly>,
    Vec<RescueTransferPlan>,
)> {
    // 1. Live CSV audit directly from `<workspace>/sap/s4/` and `<workspace>/sap/b1/`.
    let s4_dir = ws_path.join("sap").join("s4");
    let b1_dir = ws_path.join("sap").join("b1");
    if s4_dir.is_dir() || b1_dir.is_dir() {
        let mut snapshot = SapLandscapeSnapshot::new(
            format!("ffi-live-{}", ctx.workspace_name),
            Utc::now().date_naive(),
        )
        .with_fx_table(ctx.fx_table.clone());

        let mut loaded_any = false;
        if s4_dir.is_dir()
            && let Some(s4) = load_s4_extract_from_dir(&s4_dir, ctx)
        {
            snapshot = snapshot.with_s4(s4);
            loaded_any = true;
        }
        if b1_dir.is_dir()
            && let Some(b1) = load_b1_extract_from_dir(&b1_dir, ctx)
        {
            snapshot = snapshot.with_b1(b1);
            loaded_any = true;
        }

        if loaded_any {
            let result = run_shadow_audit(&snapshot);
            return Some((
                "live_csv".into(),
                result.summary,
                result.anomalies,
                result.rescue_plans,
            ));
        }
    }

    // 2. Fallback to serialized ShadowAuditResult or FederationAuditReport in state/erp_state.json.
    let val = ctx.state_sap_audit.as_ref()?;
    if let Ok(fed) = serde_json::from_value::<FederationAuditReport>(val.clone()) {
        return Some((
            "state_snapshot".into(),
            fed.summary,
            fed.anomalies,
            fed.rescue_plans,
        ));
    }
    if let Ok(audit) = serde_json::from_value::<ShadowAuditResult>(val.clone()) {
        return Some((
            "state_snapshot".into(),
            audit.summary,
            audit.anomalies,
            audit.rescue_plans,
        ));
    }
    None
}

fn load_s4_extract_from_dir(dir: &Path, ctx: &WorkspaceContext) -> Option<S4Extract> {
    let mut companies: BTreeMap<CompanyCode, Currency> = BTreeMap::new();
    let mut plant_to_company: BTreeMap<PlantId, CompanyCode> = BTreeMap::new();
    for c in &ctx.companies {
        if matches!(
            c.erp_origin,
            ErpOrigin::SapS4Hana | ErpOrigin::SapR3 | ErpOrigin::Native
        ) {
            companies.insert(c.code.clone(), c.functional_currency);
        }
    }
    for p in &ctx.plants {
        plant_to_company.insert(p.id.clone(), p.company.clone());
    }

    let mut ext = S4Extract::new(ErpOrigin::SapS4Hana);
    ext.companies = companies;
    ext.plant_to_company = plant_to_company;

    let mut any_file = false;
    if let Some(csv) = read_csv_ci(dir, "mara")
        && let Ok(rows) = S4Extract::parse_mara_csv(&csv)
    {
        ext.mara = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "marc")
        && let Ok(rows) = S4Extract::parse_marc_csv(&csv)
    {
        ext.marc = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "mard")
        && let Ok(rows) = S4Extract::parse_mard_csv(&csv)
    {
        ext.mard = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "mbew")
        && let Ok(rows) = S4Extract::parse_mbew_csv(&csv)
    {
        ext.mbew = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "stko")
        && let Ok(rows) = S4Extract::parse_stko_csv(&csv)
    {
        ext.stko = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "stpo")
        && let Ok(rows) = S4Extract::parse_stpo_csv(&csv)
    {
        ext.stpo = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "plko")
        && let Ok(rows) = S4Extract::parse_plko_csv(&csv)
    {
        ext.plko = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "plpo")
        && let Ok(rows) = S4Extract::parse_plpo_csv(&csv)
    {
        ext.plpo = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "ekko")
        && let Ok(rows) = S4Extract::parse_ekko_csv(&csv)
    {
        ext.ekko = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "ekpo")
        && let Ok(rows) = S4Extract::parse_ekpo_csv(&csv)
    {
        ext.ekpo = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "afko")
        && let Ok(rows) = S4Extract::parse_afko_csv(&csv)
    {
        ext.afko = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "vbak")
        && let Ok(rows) = S4Extract::parse_vbak_csv(&csv)
    {
        ext.vbak = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "vbap")
        && let Ok(rows) = S4Extract::parse_vbap_csv(&csv)
    {
        ext.vbap = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "mb51")
        && let Ok(rows) = S4Extract::parse_mb51_csv(&csv)
    {
        ext.mb51 = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "acdoca")
        && let Ok(rows) = S4Extract::parse_acdoca_csv(&csv)
    {
        for row in &rows {
            let co = CompanyCode::new(row.rbukrs.trim());
            if let Ok(ccy) = Currency::new(&row.rhcur) {
                ext.companies.entry(co).or_insert(ccy);
            }
        }
        ext.acdoca = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "variant_tables")
        && let Ok(rows) = S4Extract::parse_variant_tables_csv(&csv)
    {
        ext.variant_tables = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "variant_deps")
        && let Ok(rows) = S4Extract::parse_variant_deps_csv(&csv)
    {
        ext.variant_deps = rows;
        any_file = true;
    }

    if !any_file {
        return None;
    }
    Some(ext)
}

fn load_b1_extract_from_dir(dir: &Path, ctx: &WorkspaceContext) -> Option<B1Extract> {
    let b1_company = ctx
        .companies
        .iter()
        .find(|c| c.erp_origin == ErpOrigin::SapBusinessOne);
    let company_code = b1_company
        .map(|c| c.code.clone())
        .unwrap_or_else(|| CompanyCode::new("MX01"));
    let currency = b1_company
        .map(|c| c.functional_currency)
        .unwrap_or(Currency::MXN);
    let plant_id = ctx
        .plants
        .iter()
        .find(|p| p.company == company_code)
        .map(|p| p.id.clone())
        .unwrap_or_else(|| PlantId::new("MX-01"));

    let mut ext = B1Extract::new(company_code, plant_id, currency);
    let mut any_file = false;

    if let Some(csv) = read_csv_ci(dir, "oitm")
        && let Ok(rows) = B1Extract::parse_oitm_csv(&csv)
    {
        ext.oitm = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "oitt")
        && let Ok(rows) = B1Extract::parse_oitt_csv(&csv)
    {
        ext.oitt = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "itt1")
        && let Ok(rows) = B1Extract::parse_itt1_csv(&csv)
    {
        ext.itt1 = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "ocrd")
        && let Ok(rows) = B1Extract::parse_ocrd_csv(&csv)
    {
        ext.ocrd = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "ordr")
        && let Ok(rows) = B1Extract::parse_ordr_csv(&csv)
    {
        ext.ordr = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "rdr1")
        && let Ok(rows) = B1Extract::parse_rdr1_csv(&csv)
    {
        ext.rdr1 = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "opor")
        && let Ok(rows) = B1Extract::parse_opor_csv(&csv)
    {
        ext.opor = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "por1")
        && let Ok(rows) = B1Extract::parse_por1_csv(&csv)
    {
        ext.por1 = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "ojdt")
        && let Ok(rows) = B1Extract::parse_ojdt_csv(&csv)
    {
        ext.ojdt = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "jdt1")
        && let Ok(rows) = B1Extract::parse_jdt1_csv(&csv)
    {
        ext.jdt1 = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "oitw")
        && let Ok(rows) = B1Extract::parse_oitw_csv(&csv)
    {
        ext.oitw = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "oign")
        && let Ok(rows) = B1Extract::parse_oign_csv(&csv)
    {
        ext.oign = rows;
        any_file = true;
    }
    if let Some(csv) = read_csv_ci(dir, "oige")
        && let Ok(rows) = B1Extract::parse_oige_csv(&csv)
    {
        ext.oige = rows;
        any_file = true;
    }

    if !any_file {
        return None;
    }
    Some(ext)
}

fn read_csv_ci(dir: &Path, stem: &str) -> Option<String> {
    let expected = format!("{stem}.csv");
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if name_str.eq_ignore_ascii_case(&expected) {
            return fs::read_to_string(entry.path()).ok();
        }
    }
    None
}

fn validate_workspace_compliance(
    ws_path: &Path,
    state_records: &[StateComplianceRecord],
) -> Vec<VerifiedComplianceArtifact> {
    let comp_dir = ws_path.join("compliance");
    let mut files = Vec::new();
    if comp_dir.is_dir() {
        collect_compliance_files(&comp_dir, &mut files);
    }
    files.sort();

    let state_by_filename: BTreeMap<String, &StateComplianceRecord> = state_records
        .iter()
        .map(|r| (r.filename.to_ascii_lowercase(), r))
        .collect();

    let de_pack = DeEuCompliancePack::default();
    let mx_pack = MxCfdiPack::new();
    let us_pack = UsSalesTaxPack::with_default_rates(NexusConfig::new());

    let mut out = Vec::new();
    let mut seen_filenames: BTreeSet<String> = BTreeSet::new();

    for file_path in files {
        let rel = file_path
            .strip_prefix(&comp_dir)
            .unwrap_or(&file_path)
            .to_string_lossy()
            .replace('\\', "/");
        let filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&rel)
            .to_string();
        let lower_rel = rel.to_ascii_lowercase();
        let lower_name = filename.to_ascii_lowercase();
        let meta = state_by_filename
            .get(&lower_rel)
            .or_else(|| state_by_filename.get(&lower_name))
            .copied();

        let Ok(bytes) = fs::read(&file_path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);

        let verified = if lower_name.ends_with(".xml") {
            if lower_name == "index.xml" || text.contains("<DataSet") {
                let report = de_pack
                    .validate_gobd_index_xml(&bytes)
                    .unwrap_or_else(|e| failed_validation("xmllint-dtd:gdpdu-01-08-2002.dtd", e.to_string()));
                build_verified_artifact(
                    meta,
                    &rel,
                    &file_path,
                    "DE",
                    "GoBD/GDPdU index.xml",
                    "DE01",
                    None,
                    report,
                )
            } else if lower_name.starts_with("mx-") || text.contains("cfdi:Comprobante") {
                let uuid = extract_xml_attr(&text, "UUID");
                let artifact = ComplianceArtifact {
                    format: "MX-CFDI-4.0".into(),
                    filename: filename.clone(),
                    mime_type: "application/xml".into(),
                    content: bytes,
                    fiscal_uuid: uuid.clone(),
                    digital_signature: None,
                    validation: None,
                };
                let report = mx_pack
                    .validate_artifact(&artifact)
                    .unwrap_or_else(|e| failed_validation("xmllint-xsd:cfdv40.xsd", e.to_string()));
                build_verified_artifact(
                    meta,
                    &rel,
                    &file_path,
                    "MX",
                    "SAT CFDI 4.0 XML",
                    "MX01",
                    uuid,
                    report,
                )
            } else if lower_name.starts_with("de-")
                || text.contains("oasis:names:specification:ubl")
            {
                let format = if lower_name.contains("peppol") || text.contains("peppol") {
                    "Peppol BIS 3.0 (UBL 2.1)"
                } else {
                    "XRechnung 3.0 (UBL 2.1)"
                };
                let artifact = ComplianceArtifact {
                    format: format.into(),
                    filename: filename.clone(),
                    mime_type: "application/xml".into(),
                    content: bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                };
                let report = de_pack
                    .validate_artifact(&artifact)
                    .unwrap_or_else(|e| failed_validation("xmllint-xsd+schematron:ubl21", e.to_string()));
                build_verified_artifact(
                    meta,
                    &rel,
                    &file_path,
                    "DE",
                    format,
                    "DE01",
                    None,
                    report,
                )
            } else {
                continue;
            }
        } else if lower_name.ends_with(".json") {
            if serde_json::from_slice::<UsSalesTaxArtifact>(&bytes).is_ok() {
                let artifact = ComplianceArtifact {
                    format: "us-sales-tax-json-v1".into(),
                    filename: filename.clone(),
                    mime_type: "application/json".into(),
                    content: bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                };
                let report = us_pack
                    .validate_artifact(&artifact)
                    .unwrap_or_else(|e| failed_validation("us-sales-tax-v1", e.to_string()));
                build_verified_artifact(
                    meta,
                    &rel,
                    &file_path,
                    "US",
                    "US Sales Tax Invoice JSON",
                    "US01",
                    None,
                    report,
                )
            } else if let Ok(ret) = serde_json::from_slice::<UsSalesTaxReturn>(&bytes) {
                let report = validate_us_sales_tax_return(&ret);
                build_verified_artifact(
                    meta,
                    &rel,
                    &file_path,
                    "US",
                    "US Sales Tax Return JSON",
                    ret.company.as_str(),
                    None,
                    report,
                )
            } else {
                continue;
            }
        } else {
            continue;
        };

        seen_filenames.insert(lower_rel);
        seen_filenames.insert(lower_name);
        out.push(verified);
    }

    // Include any state compliance records whose files were not on disk (preserving transparency).
    for rec in state_records {
        let key = rec.filename.to_ascii_lowercase();
        if seen_filenames.contains(&key) {
            continue;
        }
        out.push(VerifiedComplianceArtifact {
            id: rec.id.clone(),
            jurisdiction: rec.jurisdiction.clone(),
            format: rec.format.clone(),
            filename: rec.filename.clone(),
            path: None,
            company: rec.company.clone(),
            invoice_id: rec.invoice_id.clone(),
            fiscal_uuid: rec.fiscal_uuid.clone(),
            valid: rec.valid,
            validator: rec.validator.clone(),
            errors: rec.errors.clone(),
            warnings: rec.warnings.clone(),
            summary: rec.summary.clone(),
        });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn build_verified_artifact(
    meta: Option<&StateComplianceRecord>,
    rel: &str,
    abs_path: &Path,
    default_jurisdiction: &str,
    default_format: &str,
    default_company: &str,
    extracted_uuid: Option<String>,
    report: ValidationReport,
) -> VerifiedComplianceArtifact {
    let summary = meta
        .map(|m| m.summary.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if report.valid {
                format!("Validated clean by {}", report.validator)
            } else {
                report
                    .errors
                    .first()
                    .cloned()
                    .unwrap_or_else(|| format!("Failed {}", report.validator))
            }
        });
    VerifiedComplianceArtifact {
        id: meta
            .map(|m| m.id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| rel.to_string()),
        jurisdiction: meta
            .map(|m| m.jurisdiction.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_jurisdiction.to_string()),
        format: meta
            .map(|m| m.format.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_format.to_string()),
        filename: rel.to_string(),
        path: Some(abs_path.to_string_lossy().into_owned()),
        company: meta
            .map(|m| m.company.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_company.to_string()),
        invoice_id: meta
            .map(|m| m.invoice_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                abs_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel)
                    .to_string()
            }),
        fiscal_uuid: extracted_uuid.or_else(|| meta.and_then(|m| m.fiscal_uuid.clone())),
        valid: report.valid,
        validator: report.validator,
        errors: report.errors,
        warnings: report.warnings,
        summary,
    }
}

fn validate_us_sales_tax_return(ret: &UsSalesTaxReturn) -> ValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if ret.currency != Currency::USD {
        errors.push(format!("expected USD currency, got {}", ret.currency));
    }
    let sum_tax: Decimal = ret.lines.iter().map(|l| l.total_tax_due).sum();
    if sum_tax.round_dp(2) != ret.total_tax_due.round_dp(2) {
        errors.push(format!(
            "line total_tax_due sum ({sum_tax}) != total_tax_due ({})",
            ret.total_tax_due
        ));
    }
    let sum_taxable: Decimal = ret.lines.iter().map(|l| l.taxable_sales).sum();
    if sum_taxable.round_dp(2) != ret.total_taxable_sales.round_dp(2) {
        errors.push(format!(
            "line taxable_sales sum ({sum_taxable}) != total_taxable_sales ({})",
            ret.total_taxable_sales
        ));
    }
    if ret.lines.is_empty() {
        warnings.push("return contains zero jurisdiction lines".into());
    }
    ValidationReport {
        valid: errors.is_empty(),
        validator: "us-sales-tax-return-v1".into(),
        errors,
        warnings,
    }
}

fn failed_validation(validator: &str, err: String) -> ValidationReport {
    ValidationReport {
        valid: false,
        validator: validator.into(),
        errors: vec![err],
        warnings: Vec::new(),
    }
}

fn collect_compliance_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_compliance_files(&path, out);
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            if matches!(ext.as_deref(), Some("xml" | "json")) {
                out.push(path);
            }
        }
    }
}

fn extract_xml_attr(xml: &str, attr_name: &str) -> Option<String> {
    let needle = format!("{attr_name}=\"");
    let start = xml.find(&needle)? + needle.len();
    let rest = &xml[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

// ============================================================================
// Formatting & Conversion Helpers
// ============================================================================

fn detect_hsm_root(path: &Path) -> Option<PathBuf> {
    if path.join("hardware").join("ledger").join("materials.json").is_file() {
        return Some(path.to_path_buf());
    }
    if path.join("ledger").join("materials.json").is_file()
        && path.file_name().and_then(|n| n.to_str()) == Some("hardware")
        && let Some(parent) = path.parent()
    {
        return Some(parent.to_path_buf());
    }
    if path.join("materials.json").is_file()
        && path.file_name().and_then(|n| n.to_str()) == Some("ledger")
        && let Some(hw) = path.parent()
        && hw.file_name().and_then(|n| n.to_str()) == Some("hardware")
        && let Some(root) = hw.parent()
    {
        return Some(root.to_path_buf());
    }
    None
}

fn hsm_summary_json(r: &HsmReconciliationReport) -> Value {
    json!({
        "hsm_root": r.hsm_root,
        "is_clean": r.is_clean(),
        "as_of": r.as_of,
        "parts_total": r.parts_total,
        "bom_assemblies": r.bom_assemblies,
        "bom_edges": r.bom_edges,
        "bom_max_depth": r.bom_max_depth,
        "bom_is_acyclic": r.bom_is_acyclic,
        "vendors_total": r.vendors_total,
        "orders_total": r.orders_total,
        "purchase_lines_total": r.purchase_lines_total,
        "purchase_spend_computed": decimal_2dp(r.purchase_spend_computed.amount),
        "purchase_spend_declared": decimal_2dp(r.purchase_spend_summary_declared.amount),
        "purchase_spend_delta": decimal_2dp(r.purchase_spend_delta.amount),
        "currency": r.purchase_spend_computed.currency.as_str(),
        "stock_resources_total": r.stock_resources_total,
        "labor_total_minutes": decimal_1dp(r.labor_total_minutes),
        "machine_time_declared_minutes": decimal_1dp(r.machine_time_declared_minutes),
        "fitted_checks_total": r.fitted_checks_total,
        "events_ingested": r.events_ingested,
        "discrepancies": r.discrepancies,
    })
}

fn reconciliation_json(rec: &InventoryReconciliation) -> Value {
    json!({
        "company": rec.company.as_str(),
        "subledger_stock_value": decimal_2dp(rec.subledger_stock_value),
        "subledger_wip_value": decimal_2dp(rec.subledger_wip_value),
        "subledger_total_value": decimal_2dp(rec.subledger_total_value),
        "gl_raw_1300": decimal_2dp(rec.gl_raw_1300),
        "gl_wip_1310": decimal_2dp(rec.gl_wip_1310),
        "gl_fg_1320": decimal_2dp(rec.gl_fg_1320),
        "gl_q_stock_1330": decimal_2dp(rec.gl_q_stock_1330),
        "gl_quarantine_1340": decimal_2dp(rec.gl_quarantine_1340),
        "gl_in_transit_1390": decimal_2dp(rec.gl_in_transit_1390),
        "gl_inventory_total": decimal_2dp(rec.gl_inventory_total),
        "difference": decimal_2dp(rec.difference),
        "is_reconciled": rec.is_reconciled && rec.difference.is_zero(),
    })
}

fn family_summary_json(model: &ProductModel, presets: Vec<Value>) -> Value {
    let chars: Vec<Value> = model
        .characteristics
        .iter()
        .map(characteristic_def_json)
        .collect();
    json!({
        "family_id": model.family_code,
        "name": model.name,
        "description": model.description,
        "plant": model.plant.as_str(),
        "currency": model.pricing.currency.as_str(),
        "base_price": decimal_2dp(model.pricing.base_price),
        "characteristics": chars,
        "presets": presets,
    })
}

fn characteristic_def_json(def: &CharacteristicDef) -> Value {
    let (kind, options, min, max, step) = match &def.characteristic {
        Characteristic::Enum(opts) => (
            "enum",
            Some(opts.iter().map(|o| Value::String(o.clone())).collect::<Vec<_>>()),
            None,
            None,
            None,
        ),
        Characteristic::IntRange { min, max, step } => {
            let discrete = def
                .characteristic
                .enumerate_values()
                .filter(|v| v.len() <= 16)
                .map(|vals| vals.iter().map(char_value_to_json).collect::<Vec<_>>());
            (
                "int_range",
                discrete,
                Some(json!(min)),
                Some(json!(max)),
                Some(json!(step)),
            )
        }
        Characteristic::DecimalRange { min, max, step } => (
            "decimal_range",
            None,
            Some(json!(min.to_string())),
            Some(json!(max.to_string())),
            Some(json!(step.to_string())),
        ),
        Characteristic::Bool => (
            "bool",
            Some(vec![json!(false), json!(true)]),
            None,
            None,
            None,
        ),
    };
    json!({
        "name": def.name,
        "label": def.label,
        "unit": def.unit,
        "required": def.required,
        "kind": kind,
        "options": options,
        "min": min,
        "max": max,
        "step": step,
        "default": def.default.as_ref().map(char_value_to_json),
    })
}

fn parse_configuration_input(
    model: &ProductModel,
    selections: &Map<String, Value>,
) -> Result<ConfigurationInput, (&'static str, String)> {
    let mut input = ConfigurationInput::new();
    for (key, raw_val) in selections {
        let def = model.characteristic(key).ok_or_else(|| {
            (
                "bad_request",
                format!(
                    "unknown characteristic '{key}' for family '{}'",
                    model.family_code
                ),
            )
        })?;
        let parsed = match (&def.characteristic, raw_val) {
            (Characteristic::Enum(_), Value::String(s)) => CharacteristicValue::Enum(s.clone()),
            (Characteristic::IntRange { .. }, Value::Number(n)) => {
                let i = n.as_i64().ok_or_else(|| {
                    ("bad_request", format!("characteristic '{key}' expects an integer"))
                })?;
                CharacteristicValue::Int(i)
            }
            (Characteristic::IntRange { .. }, Value::String(s)) => {
                let i = s.trim().parse::<i64>().map_err(|_| {
                    (
                        "bad_request",
                        format!("characteristic '{key}' expects an integer, got '{s}'"),
                    )
                })?;
                CharacteristicValue::Int(i)
            }
            (Characteristic::DecimalRange { .. }, Value::Number(n)) => {
                let d = Decimal::from_str(&n.to_string()).map_err(|_| {
                    ("bad_request", format!("characteristic '{key}' expects a decimal"))
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Characteristic::DecimalRange { .. }, Value::String(s)) => {
                let d = Decimal::from_str(s.trim()).map_err(|_| {
                    (
                        "bad_request",
                        format!("characteristic '{key}' expects a decimal, got '{s}'"),
                    )
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Characteristic::Bool, Value::Bool(b)) => CharacteristicValue::Bool(*b),
            (Characteristic::Bool, Value::String(s)) => match s.trim().to_ascii_lowercase().as_str()
            {
                "true" | "1" | "yes" => CharacteristicValue::Bool(true),
                "false" | "0" | "no" => CharacteristicValue::Bool(false),
                _ => {
                    return Err((
                        "bad_request",
                        format!("characteristic '{key}' expects a boolean, got '{s}'"),
                    ));
                }
            },
            _ => {
                return Err((
                    "bad_request",
                    format!(
                        "characteristic '{key}' expects {}, got {raw_val}",
                        def.characteristic.kind_name()
                    ),
                ));
            }
        };
        input.set(key.clone(), parsed);
    }
    Ok(input)
}

fn char_value_to_json(val: &CharacteristicValue) -> Value {
    match val {
        CharacteristicValue::Enum(s) => Value::String(s.clone()),
        CharacteristicValue::Int(i) => json!(i),
        CharacteristicValue::Decimal(d) => Value::String(d.normalize().to_string()),
        CharacteristicValue::Bool(b) => Value::Bool(*b),
    }
}

fn extract_state_field<T: serde::de::DeserializeOwned>(
    state: Option<&Value>,
    key: &str,
) -> Option<T> {
    state
        .and_then(|v| v.get(key))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Projects `StockLedger` live from canonical MATDOC (`stock.*` carrying `movement_type`) and
/// Universal Journal (`journal.posted` / `journal.reversed`) events, skipping raw non-MATDOC
/// import telemetry events (such as `homesodamachine`'s `stock.reported` baseline snapshots).
fn project_company_ledger(
    company: &CompanyCode,
    events: &[EventEnvelope],
) -> bomcad_erp_core::ErpResult<StockLedger> {
    let filtered: Vec<EventEnvelope> = events
        .iter()
        .filter(|ev| &ev.company == company)
        .filter(|ev| {
            if ev.aggregate_type == "stock" && ev.event_type.starts_with("stock.") {
                ev.payload.get("movement_type").is_some()
            } else {
                true
            }
        })
        .cloned()
        .collect();
    StockLedger::project_events(company, &filtered)
}

/// Loads `FxTable` flexibly from `state/erp_state.json`, accepting `fx_table: { rates: [...] }`,
/// `fx_rates: [...]`, or a direct `FxRate` array (since `FxTable`'s tuple-keyed map is not a JSON map).
fn parse_state_fx_table(state: Option<&Value>) -> FxTable {
    let mut table = FxTable::new();
    let Some(state) = state else { return table };

    let candidates = [
        state.get("fx_table").and_then(|v| v.get("rates")),
        state.get("fx_table"),
        state.get("fx_rates"),
    ];
    for cand in candidates.into_iter().flatten() {
        if let Ok(rates) = serde_json::from_value::<Vec<FxRate>>(cand.clone()) {
            for r in rates {
                let _ = table.insert(r);
            }
            if !rates_empty(&table) {
                return table;
            }
        }
        if let Some(obj) = cand.as_object() {
            for val in obj.values() {
                if let Ok(r) = serde_json::from_value::<FxRate>(val.clone()) {
                    let _ = table.insert(r);
                }
            }
        }
    }
    table
}

fn rates_empty(table: &FxTable) -> bool {
    // Probe whether any non-identity rate was inserted by checking EUR/USD or MXN/USD or generic state.
    table
        .rate(Currency::EUR, Currency::USD, NaiveDate::MAX)
        .is_err()
        && table
            .rate(Currency::MXN, Currency::USD, NaiveDate::MAX)
            .is_err()
}

fn erp_origin_label(origin: ErpOrigin) -> &'static str {
    match origin {
        ErpOrigin::Native => "native",
        ErpOrigin::SapR3 => "sap_r3",
        ErpOrigin::SapS4Hana => "sap_s4hana",
        ErpOrigin::SapBusinessOne => "sap_b1",
    }
}

fn anomaly_category_label(cat: bomcad_sap_bridge::AnomalyCategory) -> &'static str {
    use bomcad_sap_bridge::AnomalyCategory::*;
    match cat {
        DirtyMasterData => "dirty_master_data",
        DriftedOrBrokenBom => "drifted_or_broken_bom",
        CadErpDrift => "cad_erp_drift",
        IntercompanyRekeyBreak => "intercompany_rekey_break",
        GrIrAndInventoryGlBreak => "gr_ir_and_inventory_gl_break",
        BlindRegionalAtpGap => "blind_regional_atp_gap",
    }
}

fn md04_kind_label(kind: &bomcad_mrp::Md04ElementKind) -> String {
    use bomcad_mrp::{DemandSource, Md04ElementKind, SupplySource};
    match kind {
        Md04ElementKind::Stock => "stock".into(),
        Md04ElementKind::ScheduledReceipt(SupplySource::PurchaseOrder) => "po_receipt".into(),
        Md04ElementKind::ScheduledReceipt(SupplySource::WorkOrder) => "wo_receipt".into(),
        Md04ElementKind::ScheduledReceipt(SupplySource::StockTransferOrder) => "sto_receipt".into(),
        Md04ElementKind::IndependentDemand(DemandSource::SalesOrder) => "sales_order".into(),
        Md04ElementKind::IndependentDemand(DemandSource::Wbs(_)) => "eto_wbs".into(),
        Md04ElementKind::IndependentDemand(DemandSource::Forecast) => "forecast".into(),
        Md04ElementKind::DependentDemand => "dependent_demand".into(),
        Md04ElementKind::PlannedOrder(PlannedOrderKind::Make) => "planned_make".into(),
        Md04ElementKind::PlannedOrder(PlannedOrderKind::Buy) => "planned_buy".into(),
        Md04ElementKind::PlannedOrder(PlannedOrderKind::Transfer { .. }) => {
            "planned_transfer".into()
        }
    }
}

fn mrp_exception_label(kind: MrpExceptionKind) -> &'static str {
    match kind {
        MrpExceptionKind::Expedite => "expedite",
        MrpExceptionKind::Defer => "defer",
        MrpExceptionKind::Cancel => "cancel",
        MrpExceptionKind::PastDue => "past_due",
        MrpExceptionKind::Shortage => "shortage",
        MrpExceptionKind::SafetyStockBreach => "safety_stock_breach",
    }
}

fn decimal_2dp(d: Decimal) -> String {
    format!("{:.2}", d.round_dp(2))
}

fn decimal_1dp(d: Decimal) -> String {
    format!("{:.1}", d.round_dp(1))
}

fn short_sha256(bytes: &[u8]) -> String {
    let hex = format!("{:x}", Sha256::digest(bytes));
    hex[..16].to_string()
}

fn required_workspace(
    fields: &Map<String, Value>,
    op: &str,
) -> Result<PathBuf, (&'static str, String)> {
    let raw = required_text(fields, "workspace", op)?;
    Ok(PathBuf::from(raw))
}

fn required_text<'a>(
    fields: &'a Map<String, Value>,
    key: &str,
    op: &str,
) -> Result<&'a str, (&'static str, String)> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ("bad_request", format!("{op} needs {key}, non-empty text")))
}

fn optional_text<'a>(
    fields: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.as_str())),
        Some(Value::String(_)) => Ok(None),
        Some(_) => Err(("bad_request", format!("{key} must be text or null"))),
    }
}

fn optional_bool(
    fields: &Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(("bad_request", format!("{key} must be a boolean or null"))),
    }
}

fn allow(op: &str, fields: &Map<String, Value>, keys: &[&str]) -> Result<(), (&'static str, String)> {
    match fields
        .keys()
        .find(|k| *k != "op" && !keys.contains(&k.as_str()))
    {
        Some(key) => {
            let takes = if keys.is_empty() {
                "takes nothing else".to_owned()
            } else {
                format!("takes {}", keys.join(", "))
            };
            Err(("bad_request", format!("{op} has no key {key:?}; it {takes}")))
        }
        None => Ok(()),
    }
}

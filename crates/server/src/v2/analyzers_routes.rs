//! Wave 3 Deterministic Analyzers under `/api/v2/tenants/{tenant}/analyzers/*`.
//!
//! Pure, honest deterministic Rust analysis engines (zero in-app LLM/chat, zero fabricated
//! substitutes/vendors/expedites):
//! - `POST /tenants/{tenant}/analyzers/shortage`: Live multi-plant `TenantDb` + `MasterStore`
//!   MRP II (`MrpV2Input`) + Finite-Capacity APS (`ApsConfig`) shortage & real
//!   `items.approved_substitutes` / caller 3D `bomcad-fit` analyzer, with optional idempotent
//!   `ProposalBus` staging (`stage_proposals: true`).
//! - `POST /tenants/{tenant}/analyzers/invoice-match`: Real XRechnung UBL 2.1 / SAT CFDI 4.0 /
//!   ANSI X12 `810` / SAP IDoc `INVOIC02` + PDF / plain-text / JSON invoice extractor + live
//!   3-way match against `EventStore`, `MasterStore`, and `Books` Purchase Orders & Goods Receipts.
//! - `POST /tenants/{tenant}/analyzers/sap-audit`: Dual-SAP (`S/4HANA` + `Business One`) shadow
//!   auditor running against live tenant master/stock data and/or supplied SAP extracts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::routing::post;
use bomcad_books::purchasing::{BooksGoodsReceipt, BooksPurchaseOrder};
use bomcad_books::receipts::{extract_receipt_fields_locally, extract_text_from_pdf_bytes};
use bomcad_copilots::shortage::{
    DeterministicShortageV2Request, analyze_shortages_deterministic_v2,
};
use bomcad_copilots::{
    ApprovalQueue, CopilotKind, ExpediteOption, IncomingInvoicePayload, InvoiceLineDiscrepancy,
    InvoiceMatchCopilotReport, InvoiceMatchRequest, ProposalAction, ProposalBus, ProposalRequest,
    ProposalSeverity, RealPirBreak, RealVendorSourcing, StageProposalRequest, SubstituteCandidate,
    SubstituteFitSpec, VerifiedCrossPlantExcess, run_invoice_match_copilot_x12_batch,
    run_sap_repair_from_anomalies, stage_shortage_proposals,
};
use bomcad_erp_core::contracts::{ProposalRecord, ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    CompanyCode, Currency, ErpOrigin, EventFilter, EventStore, InMemoryEventStore, Money, PartId,
    Permission, PlantId, Role, StorageLocation, Unit, ValidationReport, VendorId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus, SpecialProcurement, VendorRecord,
};
use bomcad_mrp::{DemandSource, IndependentDemand, MakeOrBuyV2};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{
    GoodsReceipt, GoodsReceiptLine, MatchTolerance, PoLine, PoStatus, PurchaseOrder,
    ThreeWayMatchResult, VendorInvoice, VendorInvoiceLine, three_way_match,
};
use bomcad_sap_bridge::{
    B1Extract, MaraRow, MarcRow, MardRow, S4Extract, SapLandscapeSnapshot, ShadowAnomaly, StkoRow,
    StpoRow, federate_and_audit, run_shadow_audit,
};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::mrp_routes::hydrate_live_tenant_mrp;
use crate::v2::proposals_routes::{build_live_verification_context, parse_scene_value_or_path};
use crate::v2::state::V2State;

/// Builds the Wave 3 Deterministic Analyzer routes merged into `/api/v2`.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/analyzers/shortage",
            post(post_analyze_shortage),
        )
        .route(
            "/tenants/{tenant}/analyzers/invoice-match",
            post(post_analyze_invoice_match),
        )
        .route(
            "/tenants/{tenant}/analyzers/sap-audit",
            post(post_analyze_sap_audit),
        )
}

// ============================================================================
// Shared Tenant Hydration Helpers
// ============================================================================

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

fn parse_opt_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!("invalid date '{s}' for '{field}'; expected YYYY-MM-DD"))
            }),
    }
}

fn parse_opt_decimal(raw: Option<&Value>, field: &str) -> Result<Option<Decimal>, ApiV2Err> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s
            .trim()
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{s}' for '{field}'"))),
        Some(Value::Number(n)) => n
            .to_string()
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ApiV2Err::validation(format!("invalid number '{n}' for '{field}'"))),
        Some(_) => Err(ApiV2Err::validation(format!(
            "invalid numeric value for '{field}'"
        ))),
    }
}

fn parse_currency_str(raw: Option<&str>, default: Currency) -> Currency {
    match raw.map(str::trim).unwrap_or("").to_ascii_uppercase().as_str() {
        "USD" => Currency::USD,
        "EUR" => Currency::EUR,
        "MXN" => Currency::MXN,
        "GBP" => Currency::GBP,
        "CAD" => Currency::CAD,
        "JPY" => Currency::JPY,
        "CHF" => Currency::CHF,
        _ => default,
    }
}

fn sanitize_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_uppercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches(['_', '-']).to_string()
}

// ============================================================================
// 1. POST /api/v2/tenants/{tenant}/analyzers/shortage
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CallerSubstituteInput {
    pub substitute_part_id: String,
    pub replaces_part_id: String,
    #[serde(default)]
    pub parent_part_id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub vendor_id: String,
    #[serde(default)]
    pub unit: Option<String>,
    pub unit_cost: Value,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<Value>,
    #[serde(default)]
    pub lead_days: u32,
    #[serde(default)]
    pub initial_stock: Option<Value>,
    #[serde(default)]
    pub scene: Option<Value>,
    #[serde(default)]
    pub cad_path: Option<String>,
    #[serde(default)]
    pub fit_specs: Vec<SubstituteFitSpec>,
}

#[derive(Debug, Deserialize)]
pub struct CallerExpediteQuoteInput {
    pub part_id: String,
    pub vendor_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    pub expedited_lead_days: u32,
    pub expedited_unit_price: Value,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ShortageAnalyzerBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub rush_part_id: Option<String>,
    #[serde(default)]
    pub rush_qty: Option<Value>,
    #[serde(default)]
    pub rush_due_date: Option<String>,
    #[serde(default)]
    pub lead_time_delta_days: Option<u32>,
    #[serde(default)]
    pub substitute_candidates: Vec<CallerSubstituteInput>,
    #[serde(default)]
    pub expedite_quotes: Vec<CallerExpediteQuoteInput>,
    #[serde(default)]
    pub stage_proposals: bool,
}

/// `POST /api/v2/tenants/{tenant}/analyzers/shortage`
///
/// Honest deterministic multi-plant MRP II + Finite-Capacity APS shortage + approved-substitute
/// 3D `bomcad-fit` analyzer over live `TenantDb` + `MasterStore` (ZERO synthetic `-ALT-FIT`,
/// ZERO `volttrack_family()`, ZERO fake expedite quotes, ZERO `vendors.first()`, ZERO
/// `ProjectQStock` leakage).
pub async fn post_analyze_shortage(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req_body: ShortageAnalyzerBody = if body.is_empty() {
        ShortageAnalyzerBody::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    let planning_date = parse_opt_date(req_body.planning_date.as_deref(), "planning_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    let explicit_plant = req_body
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let scope_all_plants = explicit_plant.is_none();

    let mut hydrated = hydrate_live_tenant_mrp(&db, &company, explicit_plant, planning_date, None)?;
    let target_plant = explicit_plant
        .map(PlantId::new)
        .or_else(|| {
            hydrated
                .plants
                .iter()
                .find(|p| principal.actor.can_access_scope(&company, Some(&p.plant_id)))
                .map(|p| p.plant_id.clone())
        })
        .unwrap_or_else(|| hydrated.default_plant.clone());

    principal
        .authorize_plant(&company, Some(&target_plant), Permission::RunSimulation)
        .map_err(map_erp_err_v2)?;
    if req_body.stage_proposals {
        principal
            .authorize_plant(&company, Some(&target_plant), Permission::WriteDraft)
            .map_err(map_erp_err_v2)?;
    }

    let functional_currency = hydrated.currency;
    let lead_delta = req_body.lead_time_delta_days.unwrap_or(0);
    if lead_delta > 0 {
        for part in &mut hydrated.mrp_v2.parts {
            if (scope_all_plants || part.plant == target_plant)
                && (matches!(part.make_or_buy, MakeOrBuyV2::Buy)
                    || part.subcontract_vendor.is_some())
            {
                part.lead_days = part.lead_days.saturating_add(lead_delta);
            }
        }
    }

    // Apply optional caller rush demand onto live multi-plant `MrpV2Input`.
    if let (Some(rush_part), Some(rush_qty)) = (
        req_body
            .rush_part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        parse_opt_decimal(req_body.rush_qty.as_ref(), "rush_qty")?,
    ) && rush_qty > Decimal::ZERO
    {
        let due = parse_opt_date(req_body.rush_due_date.as_deref(), "rush_due_date")?
            .unwrap_or_else(|| planning_date + Duration::days(3));
        let rush_pid = PartId::new(rush_part);
        if !hydrated
            .mrp_v2
            .parts
            .iter()
            .any(|p| p.part_id == rush_pid && p.plant == target_plant)
        {
            hydrated.mrp_v2.parts.push(bomcad_mrp::MrpPartV2::new(
                rush_pid.clone(),
                target_plant.clone(),
                MakeOrBuyV2::Buy,
                5u32.saturating_add(lead_delta),
                hydrated
                    .items_by_id
                    .get(&rush_pid)
                    .map(|i| i.standard_unit_cost_6dp)
                    .unwrap_or(Decimal::ZERO),
            ));
        }
        hydrated.mrp_v2.independent_demands.push(IndependentDemand {
            id: format!("ANALYZER-RUSH-{rush_part}"),
            part_id: rush_pid,
            plant: target_plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: rush_qty,
        });
    }

    // Build authoritative per-part vendor/PIR sourcing ONLY from configured `preferred_vendor_id`
    // or real live non-cancelled POs accessible to the actor (ZERO fabricated vendors).
    let mut part_vendors: BTreeMap<PartId, RealVendorSourcing> = BTreeMap::new();
    for item in hydrated.items_by_id.values() {
        let settings = item
            .plant_mrp
            .get(target_plant.as_str())
            .cloned()
            .or_else(|| {
                item.plant_mrp
                    .values()
                    .find(|s| s.preferred_vendor_id.is_some())
                    .cloned()
            })
            .unwrap_or_default();
        let effective_lead = settings.lead_time_days.saturating_add(lead_delta);

        let vendor_from_settings = settings.preferred_vendor_id.clone().or_else(|| {
            item.plant_mrp
                .values()
                .find_map(|s| s.preferred_vendor_id.clone())
        });
        let vendor_from_po = hydrated
            .master_pos
            .iter()
            .filter(|po| {
                !matches!(po.status, PurchaseOrderStatus::Cancelled)
                    && principal
                        .actor
                        .can_access_scope(&po.company, Some(&po.plant_id))
            })
            .find_map(|po| {
                po.lines
                    .iter()
                    .find(|l| l.item_id == item.id)
                    .map(|l| (po.vendor_id.clone(), l.unit_cost, po.currency))
            });

        if let Some(vid) = vendor_from_settings {
            let pir_breaks = settings
                .pir_price_breaks
                .iter()
                .map(|b| RealPirBreak {
                    min_qty: b.min_qty,
                    unit_price: b.unit_price_6dp,
                    currency: b.currency,
                    lead_time_days: b.lead_time_days,
                })
                .collect();
            part_vendors.insert(
                item.id.clone(),
                RealVendorSourcing {
                    vendor_id: vid,
                    unit: item.base_unit,
                    unit_cost: item.standard_unit_cost_6dp,
                    currency: functional_currency,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: effective_lead,
                    description: Some(item.name.clone()),
                    pir_breaks,
                },
            );
        } else if let Some((vid, po_price, po_ccy)) = vendor_from_po {
            let cost = if po_price > Decimal::ZERO {
                po_price
            } else {
                item.standard_unit_cost_6dp
            };
            part_vendors.insert(
                item.id.clone(),
                RealVendorSourcing {
                    vendor_id: vid,
                    unit: item.base_unit,
                    unit_cost: cost,
                    currency: po_ccy,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: effective_lead,
                    description: Some(item.name.clone()),
                    pir_breaks: Vec::new(),
                },
            );
        }
    }

    // Build VERIFIED cross-plant excess unrestricted stock across ALL accessible plants in this
    // company (strictly excluding `ProjectQStock`, `Quarantine`, `Blocked`, `InTransit`,
    // `AtSubcontractor`, `SalesOrderEStock`, donor safety stock, and live donor open demands!).
    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let mut plant_unrestricted: BTreeMap<(PlantId, PartId), (Decimal, StorageLocation, Unit)> =
        BTreeMap::new();
    let mut plant_q_stock: BTreeMap<(PlantId, PartId), Decimal> = BTreeMap::new();
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                let entry = plant_unrestricted
                    .entry((pos.key.plant.clone(), pos.key.part_id.clone()))
                    .or_insert_with(|| {
                        (
                            Decimal::ZERO,
                            pos.key.storage_location.clone(),
                            pos.base_unit,
                        )
                    });
                entry.0 += pos.on_hand;
            }
            StockBucket::ProjectQStock(_) => {
                *plant_q_stock
                    .entry((pos.key.plant.clone(), pos.key.part_id.clone()))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::Quarantine
            | StockBucket::Blocked
            | StockBucket::InTransit
            | StockBucket::AtSubcontractor { .. }
            | StockBucket::SalesOrderEStock { .. }
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {}
        }
    }

    // Aggregate live donor-plant open requirements (open SOs excluding Shipped/Invoiced/Cancelled/
    // Closed, open PIRs, and open WO RESB reservations) from hydrated `MrpV2Input`.
    let mut plant_open_demands: BTreeMap<(PlantId, PartId), Decimal> = BTreeMap::new();
    for dem in &hydrated.mrp_v2.independent_demands {
        *plant_open_demands
            .entry((dem.plant.clone(), dem.part_id.clone()))
            .or_insert(Decimal::ZERO) += dem.qty;
    }
    for res in &hydrated.mrp_v2.wo_reservations {
        *plant_open_demands
            .entry((res.plant.clone(), res.part_id.clone()))
            .or_insert(Decimal::ZERO) += res.open_qty;
    }

    let mut cross_plant_excess = Vec::new();
    for ((donor_plant, part_id), (unrestricted_qty, from_sloc, unit)) in &plant_unrestricted {
        if (!scope_all_plants && donor_plant == &target_plant)
            || !principal
                .actor
                .can_access_scope(&company, Some(donor_plant))
        {
            continue;
        }
        let donor_safety = hydrated
            .items_by_id
            .get(part_id)
            .and_then(|it| it.plant_mrp.get(donor_plant.as_str()))
            .map(|s| s.safety_stock.max(Decimal::ZERO))
            .unwrap_or(Decimal::ZERO);
        let donor_demand = plant_open_demands
            .get(&(donor_plant.clone(), part_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let reserved = donor_safety + donor_demand;
        let excess = (*unrestricted_qty - reserved).max(Decimal::ZERO);
        let excluded_q = plant_q_stock
            .get(&(donor_plant.clone(), part_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        if excess > Decimal::ZERO {
            cross_plant_excess.push(VerifiedCrossPlantExcess {
                from_company: company.clone(),
                from_plant: donor_plant.clone(),
                from_storage_location: from_sloc.clone(),
                to_storage_location: StorageLocation::new("RAW1"),
                part_id: part_id.clone(),
                source_unrestricted_qty: *unrestricted_qty,
                source_reserved_qty: reserved,
                excess_available_qty: excess,
                excluded_project_q_qty: excluded_q,
                unit: *unit,
                transit_working_days: 3,
                transfer_cost_per_unit: Decimal::ZERO,
                currency: functional_currency,
            });
        }
    }

    // Parse explicit caller-supplied expedite quotes (zero fabricated quotes).
    let mut explicit_expedite_quotes = Vec::new();
    for exp in &req_body.expedite_quotes {
        let price = parse_opt_decimal(Some(&exp.expedited_unit_price), "expedited_unit_price")?
            .ok_or_else(|| ApiV2Err::validation("expedite quote requires expedited_unit_price"))?;
        let fx = parse_opt_decimal(exp.fx_rate_to_functional.as_ref(), "fx_rate_to_functional")?
            .unwrap_or(Decimal::ONE);
        explicit_expedite_quotes.push(ExpediteOption {
            part_id: PartId::new(exp.part_id.trim()),
            vendor_id: VendorId::new(exp.vendor_id.trim()),
            description: exp
                .description
                .clone()
                .unwrap_or_else(|| format!("Quoted expedite for {}", exp.part_id)),
            unit: exp
                .unit
                .as_deref()
                .and_then(|u| Unit::parse(u).ok())
                .unwrap_or(Unit::Ea),
            expedited_lead_days: exp.expedited_lead_days,
            expedited_unit_price: price,
            currency: parse_currency_str(exp.currency.as_deref(), functional_currency),
            fx_rate_to_functional: fx,
        });
    }

    // Build REAL 3D substitute candidates from:
    // (a) explicit caller-supplied candidates with real scenes/CAD files, AND
    // (b) `ItemRecord.plant_mrp[plant].approved_substitutes` in `MasterStore` whose substitute
    //     `ItemRecord` references a real CAD file on disk!
    let mut substitute_candidates = Vec::new();
    let mut seen_sub_pairs: BTreeSet<(PartId, PartId)> = BTreeSet::new();

    for cand in &req_body.substitute_candidates {
        let Some(scene) = parse_scene_value_or_path(
            &state,
            &tenant,
            cand.scene.as_ref(),
            cand.cad_path.as_deref(),
            "substitute",
        )? else {
            return Err(ApiV2Err::validation(format!(
                "substitute candidate '{}' requires either inline 'scene' or 'cad_path'",
                cand.substitute_part_id
            )));
        };
        let cost = parse_opt_decimal(Some(&cand.unit_cost), "unit_cost")?.ok_or_else(|| {
            ApiV2Err::validation("substitute candidate requires valid unit_cost")
        })?;
        let fx = parse_opt_decimal(cand.fx_rate_to_functional.as_ref(), "fx_rate_to_functional")?
            .unwrap_or(Decimal::ONE);
        let init_stk = parse_opt_decimal(cand.initial_stock.as_ref(), "initial_stock")?
            .unwrap_or(Decimal::ZERO);
        let sub_id = PartId::new(cand.substitute_part_id.trim());
        let rep_id = PartId::new(cand.replaces_part_id.trim());
        seen_sub_pairs.insert((rep_id.clone(), sub_id.clone()));
        substitute_candidates.push(SubstituteCandidate {
            substitute_part_id: sub_id,
            replaces_part_id: rep_id,
            parent_part_id: cand
                .parent_part_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PartId::new),
            description: cand
                .description
                .clone()
                .unwrap_or_else(|| format!("Approved substitute {}", cand.substitute_part_id)),
            vendor_id: VendorId::new(cand.vendor_id.trim()),
            unit: cand
                .unit
                .as_deref()
                .and_then(|u| Unit::parse(u).ok())
                .unwrap_or(Unit::Ea),
            unit_cost: cost,
            currency: parse_currency_str(cand.currency.as_deref(), functional_currency),
            fx_rate_to_functional: fx,
            lead_days: cand.lead_days,
            initial_stock: init_stk,
            assembly_scene: scene,
            fit_specs: cand.fit_specs.clone(),
        });
    }

    // Wire real `items.approved_substitutes` from `MasterStore` when substitute items carry real CAD files.
    for item in hydrated.items_by_id.values() {
        let approved_subs: Vec<&String> = item
            .plant_mrp
            .get(target_plant.as_str())
            .map(|s| s.approved_substitutes.iter().collect())
            .filter(|v: &Vec<&String>| !v.is_empty())
            .unwrap_or_else(|| {
                item.plant_mrp
                    .values()
                    .flat_map(|s| s.approved_substitutes.iter())
                    .collect()
            });
        for sub_code in approved_subs {
            let sub_id = PartId::new(sub_code.trim());
            if sub_id.as_str().is_empty()
                || !seen_sub_pairs.insert((item.id.clone(), sub_id.clone()))
            {
                continue;
            }
            let Some(sub_item) = hydrated.items_by_id.get(&sub_id) else {
                continue;
            };
            let Some(cad_file) = sub_item
                .cad_file
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Ok(Some(scene)) = parse_scene_value_or_path(
                &state,
                &tenant,
                None,
                Some(cad_file),
                sub_id.as_str(),
            ) else {
                continue;
            };
            if scene.solids.len() < 2 {
                continue;
            }
            let sub_settings = sub_item
                .plant_mrp
                .get(target_plant.as_str())
                .cloned()
                .unwrap_or_default();
            let Some(vendor_id) = sub_settings
                .preferred_vendor_id
                .or_else(|| part_vendors.get(&sub_id).map(|s| s.vendor_id.clone()))
            else {
                continue;
            };
            let a = scene.solids[0].name.clone();
            let b = scene.solids[1].name.clone();
            let sub_stock = hydrated
                .mrp_v2
                .plant_initial_stock
                .get(&(sub_id.clone(), target_plant.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            substitute_candidates.push(SubstituteCandidate {
                substitute_part_id: sub_id.clone(),
                replaces_part_id: item.id.clone(),
                parent_part_id: None,
                description: sub_item.name.clone(),
                vendor_id,
                unit: sub_item.base_unit,
                unit_cost: sub_item.standard_unit_cost_6dp,
                currency: functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: sub_settings.lead_time_days,
                initial_stock: sub_stock,
                assembly_scene: scene,
                fit_specs: vec![SubstituteFitSpec::clearance(
                    format!("fit-approved-{}", sub_id.as_str()),
                    format!("Approved substitute 3D clearance ({a} vs {b})"),
                    a,
                    b,
                    0.5,
                )],
            });
        }
    }

    let aps_enabled = hydrated.aps_config.is_some();
    let excluded_q_positions = hydrated.excluded_q_stock_count;
    let req = DeterministicShortageV2Request {
        company: company.clone(),
        plant: target_plant.clone(),
        scope_all_plants,
        functional_currency,
        mrp_v2: hydrated.mrp_v2,
        baseline_mrp: None,
        aps_config: hydrated.aps_config,
        part_vendors,
        cross_plant_excess,
        explicit_expedite_quotes,
        substitute_candidates,
        fit_options: None,
        tenant_slug: Some(tenant.clone()),
    };

    let mut report =
        analyze_shortages_deterministic_v2(&req, &principal.actor).map_err(map_erp_err_v2)?;

    if req_body.stage_proposals && !report.recommendations.is_empty() {
        let ctx = build_live_verification_context(&db, &company)?;
        let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
        let staged = stage_shortage_proposals(
            &mut report,
            &mut bus,
            db.as_ref(),
            &principal.actor,
            &ctx,
            Some(tenant.clone()),
        )
        .map_err(map_erp_err_v2)?;
        if !staged.is_empty() {
            state.publish_tenant_event(
                &tenant,
                json!({
                    "kind": "analyzer.shortage.proposals_staged",
                    "company": company.as_str(),
                    "plant": target_plant.as_str(),
                    "staged_count": staged.len(),
                    "proposal_ids": staged.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                    "actor": principal.actor.id,
                }),
            );
        }
    }

    ok_v2(json!({
        "analyzer": "shortage_and_3d_fit",
        "scope_all_plants": scope_all_plants,
        "aps_enabled": aps_enabled,
        "excluded_project_q_stock_positions": excluded_q_positions,
        "report": report,
    }))
}

// ============================================================================
// 2. POST /api/v2/tenants/{tenant}/analyzers/invoice-match
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct InvoiceMatchAnalyzerBody {
    /// `"xrechnung"`, `"cfdi"`, `"x12_810"`, `"idoc_invoic02"`, `"pdf"`, `"text"`, `"json"`, or `"auto"`.
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub payload: Option<String>,
    #[serde(default)]
    pub invoice_text: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub invoice_json: Option<Value>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "po_id")]
    pub po_id_hint: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub price_tolerance_pct: Option<Value>,
    #[serde(default)]
    pub qty_tolerance_pct: Option<Value>,
    #[serde(default)]
    pub stage_proposals: bool,
}

fn decode_base64_bytes(raw: &str) -> Result<Vec<u8>, ApiV2Err> {
    let trimmed = raw.trim();
    let b64 = match trimmed.find(";base64,") {
        Some(idx) => &trimmed[idx + 8..],
        None => trimmed,
    };
    let mut vals: Vec<u8> = Vec::with_capacity(b64.len());
    let mut padding = 0usize;
    for byte in b64.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            return Err(ApiV2Err::validation("invalid base64 padding in invoice content"));
        }
        let v = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => {
                return Err(ApiV2Err::validation(
                    "invalid base64 character in invoice content",
                ));
            }
        };
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return Err(ApiV2Err::validation("truncated base64 invoice content"));
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6)
            | (vals[i + 3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
        i += 4;
    }
    match vals.len() - i {
        2 => {
            let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
            out.push(((n >> 16) & 0xFF) as u8);
        }
        3 => {
            let n = ((vals[i] as u32) << 18)
                | ((vals[i + 1] as u32) << 12)
                | ((vals[i + 2] as u32) << 6);
            out.push(((n >> 16) & 0xFF) as u8);
            out.push(((n >> 8) & 0xFF) as u8);
        }
        _ => {}
    }
    Ok(out)
}

enum ResolvedInvoiceInput {
    StructuredWire {
        payload: IncomingInvoicePayload,
        detected_format: String,
    },
    Json {
        value: Value,
        detected_format: String,
    },
    PlainText {
        text: String,
        detected_format: String,
        validator: String,
    },
}

fn try_detect_structured_wire(trimmed: &str, raw: &str) -> Option<IncomingInvoicePayload> {
    if trimmed.starts_with("ISA") {
        Some(IncomingInvoicePayload::EdiX12_810(raw.to_string()))
    } else if trimmed.starts_with("EDI_DC40") || trimmed.contains("<INVOIC02") {
        Some(IncomingInvoicePayload::SapIdocInvoic02(raw.to_string()))
    } else if trimmed.contains("Comprobante") || trimmed.contains("sat.gob.mx/cfd") {
        Some(IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec()))
    } else if trimmed.contains("<Invoice") || trimmed.contains("ubl:schema") {
        Some(IncomingInvoicePayload::XRechnungUblXml(
            raw.as_bytes().to_vec(),
        ))
    } else {
        None
    }
}

fn resolve_incoming_invoice(req: &InvoiceMatchAnalyzerBody) -> Result<ResolvedInvoiceInput, ApiV2Err> {
    let fmt = req
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_ascii_lowercase();

    if let Some(json_val) = &req.invoice_json {
        return Ok(ResolvedInvoiceInput::Json {
            value: json_val.clone(),
            detected_format: "json-invoice".to_string(),
        });
    }

    let is_pdf_hint = fmt == "pdf"
        || req
            .mime_type
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("application/pdf"))
        || req
            .filename
            .as_deref()
            .is_some_and(|f| f.to_ascii_lowercase().ends_with(".pdf"));

    // Base64 binary upload (`content_base64` or explicit `format: "pdf"` in `payload`).
    let b64_source = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if is_pdf_hint {
                req.payload
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("%PDF"))
            } else {
                None
            }
        });

    if let Some(b64) = b64_source {
        let bytes = decode_base64_bytes(b64)?;
        if bytes.is_empty() {
            return Err(ApiV2Err::validation("decoded invoice content is empty"));
        }
        if is_pdf_hint || bytes.starts_with(b"%PDF") {
            let extracted = extract_text_from_pdf_bytes(&bytes);
            let trimmed = extracted.trim();
            if trimmed.is_empty() {
                return Err(ApiV2Err::validation(
                    "could not extract selectable text from PDF invoice; supply searchable PDF, invoice_text, or structured XML/EDI/JSON",
                ));
            }
            if let Some(wire) = try_detect_structured_wire(trimmed, &extracted) {
                let detected_format = wire.format_label().to_string();
                return Ok(ResolvedInvoiceInput::StructuredWire {
                    payload: wire,
                    detected_format,
                });
            }
            if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && val.is_object()
            {
                return Ok(ResolvedInvoiceInput::Json {
                    value: val,
                    detected_format: "pdf-json-invoice".to_string(),
                });
            }
            return Ok(ResolvedInvoiceInput::PlainText {
                text: extracted,
                detected_format: "pdf-invoice".to_string(),
                validator: "local_pdf_text".to_string(),
            });
        }
        let decoded_str = String::from_utf8(bytes).map_err(|_| {
            ApiV2Err::validation(
                "binary invoice content is neither a PDF (%PDF) nor valid UTF-8 text/XML/JSON",
            )
        })?;
        return resolve_text_invoice(&fmt, &decoded_str);
    }

    // Raw `%PDF` supplied directly in `payload`.
    if let Some(raw_payload) = req.payload.as_deref()
        && raw_payload.trim_start().starts_with("%PDF")
    {
        let extracted = extract_text_from_pdf_bytes(raw_payload.as_bytes());
        if extracted.trim().is_empty() {
            return Err(ApiV2Err::validation(
                "could not extract selectable text from PDF invoice",
            ));
        }
        return Ok(ResolvedInvoiceInput::PlainText {
            text: extracted,
            detected_format: "pdf-invoice".to_string(),
            validator: "local_pdf_text".to_string(),
        });
    }

    let raw = req
        .payload
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.invoice_text.as_deref().filter(|s| !s.trim().is_empty()))
        .ok_or_else(|| {
            ApiV2Err::validation(
                "invoice-match requires one of 'payload', 'invoice_text', 'content_base64', or 'invoice_json'",
            )
        })?;

    resolve_text_invoice(&fmt, raw)
}

fn resolve_text_invoice(fmt: &str, raw: &str) -> Result<ResolvedInvoiceInput, ApiV2Err> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiV2Err::validation("invoice payload must not be empty"));
    }
    match fmt {
        "xrechnung" | "ubl" | "xrechnung_ubl_xml" | "xrechnung-ubl-2.1" => {
            let p = IncomingInvoicePayload::XRechnungUblXml(raw.as_bytes().to_vec());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "cfdi" | "cfdi40" | "cfdi_40_xml" | "mx-cfdi-4.0" => {
            let p = IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "x12" | "x12_810" | "edi_x12_810" | "edi-x12-810" => {
            let p = IncomingInvoicePayload::EdiX12_810(raw.to_string());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "idoc" | "invoic02" | "idoc_invoic02" | "sap_idoc_invoic02" | "sap-idoc-invoic02" => {
            let p = IncomingInvoicePayload::SapIdocInvoic02(raw.to_string());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "json" | "json-invoice" => {
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|e| ApiV2Err::validation(format!("invalid JSON invoice payload: {e}")))?;
            Ok(ResolvedInvoiceInput::Json {
                value,
                detected_format: "json-invoice".to_string(),
            })
        }
        "text" | "plain" | "plain_text" | "plain-text" | "plain-text-invoice" => {
            Ok(ResolvedInvoiceInput::PlainText {
                text: raw.to_string(),
                detected_format: "plain-text-invoice".to_string(),
                validator: "local_text_extractor".to_string(),
            })
        }
        "auto" => {
            if let Some(wire) = try_detect_structured_wire(trimmed, raw) {
                let lbl = wire.format_label().to_string();
                Ok(ResolvedInvoiceInput::StructuredWire {
                    payload: wire,
                    detected_format: lbl,
                })
            } else if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && val.is_object()
            {
                Ok(ResolvedInvoiceInput::Json {
                    value: val,
                    detected_format: "json-invoice".to_string(),
                })
            } else {
                Ok(ResolvedInvoiceInput::PlainText {
                    text: raw.to_string(),
                    detected_format: "plain-text-invoice".to_string(),
                    validator: "local_text_extractor".to_string(),
                })
            }
        }
        other => Err(ApiV2Err::validation(format!(
            "unsupported invoice format '{other}'; expected xrechnung, cfdi, x12_810, idoc_invoic02, pdf, text, json, or auto"
        ))),
    }
}

struct HydratedPurchaseOrders {
    orders: Vec<PurchaseOrder>,
    vendor_name_map: BTreeMap<String, VendorId>,
}

fn hydrate_live_purchase_orders(
    db: &TenantDb,
    company: &CompanyCode,
    default_plant: &PlantId,
    functional_currency: Currency,
    actor: &bomcad_erp_core::Actor,
) -> Result<HydratedPurchaseOrders, ApiV2Err> {
    let mut by_id: BTreeMap<String, PurchaseOrder> = BTreeMap::new();
    let mut vendor_name_map: BTreeMap<String, VendorId> = BTreeMap::new();

    // 1. Live event-sourced PO aggregates (`po.*`) with real GoodsReceipts.
    let po_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let po_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
    for po_id in po_ids {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, company, &po_id)
            && po.company == *company
            && actor.can_access_scope(&po.company, Some(&po.plant))
        {
            by_id.insert(po.id.clone(), po);
        }
    }

    // 2. Live MasterStore `PurchaseOrderRecord`s not already in event-sourced `po.*`.
    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    let now = Utc::now();
    for mpo in master_pos {
        if by_id.contains_key(&mpo.id)
            || !actor.can_access_scope(&mpo.company, Some(&mpo.plant_id))
        {
            continue;
        }
        let status = match mpo.status {
            PurchaseOrderStatus::Draft => PoStatus::Draft,
            PurchaseOrderStatus::Issued => PoStatus::Approved,
            PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
            PurchaseOrderStatus::Received => PoStatus::Received,
            PurchaseOrderStatus::Closed => PoStatus::Closed,
            PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
        };
        let mut lines = Vec::with_capacity(mpo.lines.len());
        let mut gr_lines = Vec::new();
        for (idx, l) in mpo.lines.iter().enumerate() {
            let line_no = (idx + 1) as u32;
            lines.push(PoLine {
                line_no,
                part_id: l.item_id.clone(),
                description: l.description.clone(),
                ordered_qty: l.qty_ordered,
                received_qty: l.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_cost,
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: mpo.expected_date,
            });
            if l.qty_received > Decimal::ZERO {
                gr_lines.push(GoodsReceiptLine {
                    po_line_no: line_no,
                    part_id: l.item_id.clone(),
                    quantity_received: l.qty_received,
                    unit: l.unit,
                    unit_price: l.unit_cost,
                    extended_value: Money::new(l.qty_received * l.unit_cost, mpo.currency)
                        .rounded(),
                    lot_id: None,
                    wbs_id: None,
                    storage_location: Some("RAW1".to_string()),
                });
            }
        }
        let receipts = if gr_lines.is_empty() {
            Vec::new()
        } else {
            vec![GoodsReceipt {
                gr_id: format!("GR-{}", mpo.id),
                po_id: mpo.id.clone(),
                company: mpo.company.clone(),
                plant: mpo.plant_id.clone(),
                vendor_id: mpo.vendor_id.clone(),
                receipt_date: mpo.order_date,
                currency: mpo.currency,
                delivery_note: None,
                journal_entry_id: format!("JE-GR-{}", mpo.id),
                received_by: "master-sync".to_string(),
                lines: gr_lines,
            }]
        };
        by_id.insert(
            mpo.id.clone(),
            PurchaseOrder {
                id: mpo.id,
                company: mpo.company,
                plant: mpo.plant_id,
                vendor_id: mpo.vendor_id,
                currency: mpo.currency,
                functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                status,
                rfq_id: None,
                created_by: "master".to_string(),
                approved_by: Some("master".to_string()),
                created_at: now,
                approved_at: Some(now),
                lines,
                receipts,
                cancel_reason: None,
            },
        );
    }

    // 3. Live Books Purchase Orders (`books_po` / `books.po_created`) + Goods Receipts
    //    (`books_receipt` / `books.po_received`) so small-business & hybrid tenants can
    //    3-way match PDF/text/JSON/XML/EDI invoices directly against Books POs!
    let books_po_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("books_po".to_string()),
            event_type: Some("books.po_created".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let books_receipt_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("books_receipt".to_string()),
            event_type: Some("books.po_received".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;

    let mut books_receipts_by_po: BTreeMap<String, Vec<BooksGoodsReceipt>> = BTreeMap::new();
    for ev in books_receipt_events {
        if let Ok(rec) = serde_json::from_value::<BooksGoodsReceipt>(ev.payload) {
            books_receipts_by_po
                .entry(rec.po_id.clone())
                .or_default()
                .push(rec);
        }
    }

    for ev in books_po_events {
        let Ok(bpo) = serde_json::from_value::<BooksPurchaseOrder>(ev.payload) else {
            continue;
        };
        if !bpo.vendor_name.trim().is_empty() && !bpo.vendor_id.trim().is_empty() {
            vendor_name_map.insert(
                bpo.vendor_name.trim().to_ascii_uppercase(),
                VendorId::new(bpo.vendor_id.trim()),
            );
        }
        if by_id.contains_key(&bpo.po_id) {
            continue;
        }
        let po_plant = ev.plant.clone().unwrap_or_else(|| default_plant.clone());
        let allowed = actor.can_access_scope(company, Some(&po_plant))
            || (po_plant.as_str() == "MAIN" && actor.can_access_scope(company, Some(default_plant)));
        if !allowed {
            continue;
        }

        let mut lines: Vec<PoLine> = if !bpo.lines.is_empty() {
            bpo.lines
                .iter()
                .enumerate()
                .map(|(idx, l)| PoLine {
                    line_no: if l.line_no > 0 {
                        l.line_no
                    } else {
                        (idx + 1) as u32
                    },
                    part_id: l.part_id.clone(),
                    description: l.description.clone(),
                    ordered_qty: l.quantity,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: l.unit,
                    unit_price: l.unit_cost,
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: Some(bpo.date),
                })
                .collect()
        } else {
            vec![PoLine {
                line_no: 1,
                part_id: bpo.part_id.clone(),
                description: bpo.description.clone(),
                ordered_qty: bpo.quantity,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: bpo.unit_price,
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(bpo.date),
            }]
        };

        let mut receipts: Vec<GoodsReceipt> = Vec::new();
        let bpo_vendor = VendorId::new(if bpo.vendor_id.trim().is_empty() {
            "V-SUPPLIER"
        } else {
            bpo.vendor_id.trim()
        });

        if let Some(brecs) = books_receipts_by_po.get(&bpo.po_id) {
            for rec in brecs {
                let mut gr_lines = Vec::new();
                if !rec.lines.is_empty() {
                    for rl in &rec.lines {
                        let line_idx = lines
                            .iter()
                            .position(|l| l.part_id == rl.part_id)
                            .or_else(|| (!lines.is_empty()).then_some(0));
                        if let Some(idx) = line_idx {
                            let pl = &mut lines[idx];
                            pl.received_qty += rl.quantity;
                            let goods_price = if rl.goods_unit_cost > Decimal::ZERO {
                                rl.goods_unit_cost
                            } else {
                                pl.unit_price
                            };
                            gr_lines.push(GoodsReceiptLine {
                                po_line_no: pl.line_no,
                                part_id: rl.part_id.clone(),
                                quantity_received: rl.quantity,
                                unit: rl.unit,
                                unit_price: goods_price,
                                extended_value: Money::new(
                                    rl.quantity * goods_price,
                                    functional_currency,
                                )
                                .rounded(),
                                lot_id: Some(rl.lot_id.clone()),
                                wbs_id: None,
                                storage_location: Some("MAIN".to_string()),
                            });
                        }
                    }
                } else {
                    let line_idx = lines
                        .iter()
                        .position(|l| l.part_id == rec.part_id)
                        .or_else(|| (!lines.is_empty()).then_some(0));
                    if let Some(idx) = line_idx {
                        let pl = &mut lines[idx];
                        pl.received_qty += rec.quantity;
                        let goods_price = if rec.unit_cost > Decimal::ZERO {
                            rec.unit_cost
                        } else {
                            pl.unit_price
                        };
                        gr_lines.push(GoodsReceiptLine {
                            po_line_no: pl.line_no,
                            part_id: rec.part_id.clone(),
                            quantity_received: rec.quantity,
                            unit: pl.unit,
                            unit_price: goods_price,
                            extended_value: Money::new(
                                rec.quantity * goods_price,
                                functional_currency,
                            )
                            .rounded(),
                            lot_id: Some(rec.lot_id.clone()),
                            wbs_id: None,
                            storage_location: Some("MAIN".to_string()),
                        });
                    }
                }
                if !gr_lines.is_empty() {
                    receipts.push(GoodsReceipt {
                        gr_id: rec.receipt_id.clone(),
                        po_id: bpo.po_id.clone(),
                        company: company.clone(),
                        plant: po_plant.clone(),
                        vendor_id: bpo_vendor.clone(),
                        receipt_date: rec.date,
                        currency: functional_currency,
                        delivery_note: None,
                        journal_entry_id: rec.journal_entry_id.clone(),
                        received_by: "books".to_string(),
                        lines: gr_lines,
                    });
                }
            }
        }

        let total_ordered: Decimal = lines.iter().map(|l| l.ordered_qty).sum();
        let total_received: Decimal = lines.iter().map(|l| l.received_qty).sum();
        let status = if bpo.status.eq_ignore_ascii_case("cancelled") {
            PoStatus::Cancelled
        } else if total_ordered > Decimal::ZERO && total_received >= total_ordered {
            PoStatus::Received
        } else if total_received > Decimal::ZERO {
            PoStatus::PartiallyReceived
        } else {
            PoStatus::Approved
        };

        by_id.insert(
            bpo.po_id.clone(),
            PurchaseOrder {
                id: bpo.po_id,
                company: company.clone(),
                plant: po_plant,
                vendor_id: bpo_vendor,
                currency: functional_currency,
                functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                status,
                rfq_id: None,
                created_by: "books".to_string(),
                approved_by: Some("books".to_string()),
                created_at: now,
                approved_at: Some(now),
                lines,
                receipts,
                cancel_reason: None,
            },
        );
    }

    Ok(HydratedPurchaseOrders {
        orders: by_id.into_values().collect(),
        vendor_name_map,
    })
}

struct ExtractedUnstructuredLine {
    line_no: u32,
    po_line_no: Option<u32>,
    part_id: Option<PartId>,
    qty: Decimal,
    unit_price: Decimal,
    amount: Option<Decimal>,
}

struct ExtractedUnstructuredInvoice {
    invoice_id: String,
    po_id: Option<String>,
    vendor_id: Option<VendorId>,
    vendor_name: Option<String>,
    vendor_tax_id: Option<String>,
    invoice_date: NaiveDate,
    currency: Option<Currency>,
    fx_rate: Option<Decimal>,
    lines: Vec<ExtractedUnstructuredLine>,
    subtotal: Option<Decimal>,
    total: Option<Decimal>,
    explicit_qty_hint: Option<Decimal>,
    warnings: Vec<String>,
}

fn json_str_field<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn json_dec_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        match obj.get(*k) {
            Some(Value::String(s)) => {
                let cleaned = s.trim().replace([',', '$', '€', '£'], "");
                if let Ok(d) = cleaned.parse::<Decimal>() {
                    return Some(d);
                }
            }
            Some(Value::Number(n)) => {
                if let Ok(d) = n.to_string().parse::<Decimal>() {
                    return Some(d);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_json_invoice(
    val: &Value,
    posting_date: NaiveDate,
) -> Result<ExtractedUnstructuredInvoice, ApiV2Err> {
    let obj = val
        .as_object()
        .ok_or_else(|| ApiV2Err::validation("JSON invoice payload must be a JSON object"))?;

    let invoice_id = json_str_field(obj, &["invoice_id", "invoice_number", "bill_id", "id"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("JSON-INV-{}", posting_date.format("%Y%m%d")));
    let po_id = json_str_field(
        obj,
        &["po_id", "po_number", "purchase_order_id", "order_reference"],
    )
    .map(ToOwned::to_owned);
    let vendor_id = json_str_field(obj, &["vendor_id", "supplier_id"]).map(VendorId::new);
    let vendor_name =
        json_str_field(obj, &["vendor_name", "vendor", "supplier_name", "supplier"])
            .map(ToOwned::to_owned);
    let vendor_tax_id = json_str_field(obj, &["vendor_tax_id", "tax_id", "tin", "vat_id"])
        .map(ToOwned::to_owned);
    let invoice_date = json_str_field(obj, &["invoice_date", "date", "issue_date"])
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .unwrap_or(posting_date);
    let currency = json_str_field(obj, &["currency", "ccy"]).and_then(|c| Currency::new(c).ok());
    let fx_rate = json_dec_field(obj, &["fx_rate_to_functional", "fx_rate"]);
    let subtotal = json_dec_field(obj, &["subtotal", "net_amount"]);
    let total = json_dec_field(obj, &["total", "total_amount", "amount", "grand_total"]);

    let mut lines = Vec::new();
    if let Some(arr) = obj.get("lines").and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            let Some(lo) = item.as_object() else {
                continue;
            };
            let line_no = lo
                .get("line_no")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or((idx + 1) as u32);
            let po_line_no = lo
                .get("po_line_no")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let part_id = json_str_field(lo, &["part_id", "item_id", "sku"]).map(PartId::new);
            let qty = json_dec_field(lo, &["invoiced_qty", "quantity", "qty"])
                .unwrap_or(Decimal::ZERO);
            let amount = json_dec_field(lo, &["invoiced_amount", "line_total", "amount", "total"]);
            let unit_price =
                json_dec_field(lo, &["invoiced_unit_price", "unit_price", "unit_cost"]).or_else(
                    || {
                        if qty > Decimal::ZERO {
                            amount.map(|a| (a / qty).round_dp(6))
                        } else {
                            None
                        }
                    },
                );
            if qty > Decimal::ZERO
                && let Some(up) = unit_price
            {
                lines.push(ExtractedUnstructuredLine {
                    line_no,
                    po_line_no,
                    part_id,
                    qty,
                    unit_price: up,
                    amount,
                });
            }
        }
    }

    Ok(ExtractedUnstructuredInvoice {
        invoice_id,
        po_id,
        vendor_id,
        vendor_name,
        vendor_tax_id,
        invoice_date,
        currency,
        fx_rate,
        lines,
        subtotal,
        total,
        explicit_qty_hint: json_dec_field(obj, &["quantity", "qty"]),
        warnings: Vec::new(),
    })
}

fn extract_labeled_token(text: &str, prefixes: &[&str]) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        for pfx in prefixes {
            if let Some(pos) = lower.find(pfx) {
                let after = line[pos + pfx.len()..].trim_start_matches([' ', ':', '#', '-', '\t']);
                let tok: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
                    .collect();
                let cleaned = tok.trim_matches(['.', '-', '_']).to_string();
                if cleaned.len() >= 2 && cleaned.chars().any(|c| c.is_ascii_alphanumeric()) {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn parse_money_tokens_in_line(line: &str) -> Vec<(bool, Decimal)> {
    let mut out = Vec::new();
    for raw_tok in line.split_whitespace() {
        let cleaned = raw_tok.trim_matches(|c: char| {
            matches!(c, ',' | ';' | ':' | '(' | ')' | '[' | ']' | '|')
        });
        if cleaned.is_empty() {
            continue;
        }
        let has_currency_sym =
            cleaned.starts_with('$') || cleaned.starts_with('€') || cleaned.starts_with('£');
        let num_str = cleaned
            .trim_start_matches(['$', '€', '£', '@'])
            .replace(',', "");
        if num_str.is_empty() || !num_str.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let has_decimal_pt = num_str.contains('.');
        if let Ok(d) = num_str.parse::<Decimal>()
            && d > Decimal::ZERO
        {
            out.push((has_currency_sym || has_decimal_pt, d));
        }
    }
    out
}

fn parse_plain_text_invoice(
    text: &str,
    filename: Option<&str>,
    posting_date: NaiveDate,
    purchase_orders: &[PurchaseOrder],
    po_id_hint: Option<&str>,
) -> ExtractedUnstructuredInvoice {
    let extracted = extract_receipt_fields_locally(text);
    let mut warnings = Vec::new();

    let invoice_id = extract_labeled_token(
        text,
        &[
            "invoice number",
            "invoice no.",
            "invoice no",
            "invoice #",
            "invoice id",
            "invoice:",
            "inv #",
            "inv no",
            "bill #",
            "bill no",
        ],
    )
    .or_else(|| {
        // Fallback: scan for explicit INV-... or BILL-... token anywhere in text.
        text.split_whitespace().find_map(|w| {
            let c = w.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_');
            let u = c.to_ascii_uppercase();
            if (u.starts_with("INV-") || u.starts_with("BILL-")) && c.len() >= 5 {
                Some(c.to_string())
            } else {
                None
            }
        })
    })
    .or_else(|| {
        filename
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(|f| {
                let stem = f
                    .rsplit('/')
                    .next()
                    .unwrap_or(f)
                    .split('.')
                    .next()
                    .unwrap_or(f);
                sanitize_token(stem)
            })
            .filter(|s| !s.is_empty())
    })
    .unwrap_or_else(|| format!("DOC-INV-{}", posting_date.format("%Y%m%d")));

    let mut po_id = po_id_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            extract_labeled_token(
                text,
                &[
                    "purchase order #",
                    "purchase order:",
                    "purchase order",
                    "po number",
                    "po no.",
                    "po no",
                    "po #",
                    "po:",
                    "order ref",
                ],
            )
        });

    // Cross-reference live PO IDs directly against text if no labeled PO reference matched.
    if po_id.is_none() {
        let upper_text = text.to_ascii_uppercase();
        if let Some(found) = purchase_orders
            .iter()
            .filter(|po| !po.id.trim().is_empty())
            .find(|po| upper_text.contains(&po.id.to_ascii_uppercase()))
        {
            po_id = Some(found.id.clone());
        }
    }

    let matched_po = po_id.as_deref().and_then(|pid| {
        purchase_orders
            .iter()
            .find(|po| po.id.eq_ignore_ascii_case(pid))
    });

    let upper_text = text.to_ascii_uppercase();
    let currency = if upper_text.contains(" EUR") || text.contains('€') {
        Some(Currency::EUR)
    } else if upper_text.contains(" MXN") {
        Some(Currency::MXN)
    } else if upper_text.contains(" GBP") || text.contains('£') {
        Some(Currency::GBP)
    } else if upper_text.contains(" CAD") {
        Some(Currency::CAD)
    } else if upper_text.contains(" CHF") {
        Some(Currency::CHF)
    } else if upper_text.contains(" JPY") {
        Some(Currency::JPY)
    } else if upper_text.contains(" USD") || text.contains('$') {
        Some(Currency::USD)
    } else {
        None
    };

    let explicit_qty_hint = extract_labeled_token(text, &["qty:", "qty ", "quantity:", "quantity "])
        .and_then(|t| t.replace(',', "").parse::<Decimal>().ok())
        .filter(|d| *d > Decimal::ZERO);

    // Attempt deterministic itemized line extraction against the matched PO's part IDs.
    let mut lines = Vec::new();
    if let Some(po) = matched_po {
        let mut next_line_no = 1u32;
        for raw_line in text.lines() {
            let line_upper = raw_line.to_ascii_uppercase();
            let Some(po_line) = po
                .lines
                .iter()
                .find(|pl| line_upper.contains(&pl.part_id.as_str().to_ascii_uppercase()))
            else {
                continue;
            };
            // Prefer numbers strictly AFTER the part ID so leading line numbers (`Line 1: PART ...`)
            // are never mistaken for quantities; fall back to before+after for `<qty> x PART @ <price>`.
            let part_upper = po_line.part_id.as_str().to_ascii_uppercase();
            let nums = if let Some(idx) = line_upper.find(&part_upper) {
                let after = &raw_line[idx + part_upper.len()..];
                let after_nums = parse_money_tokens_in_line(after);
                if after_nums.len() >= 2 {
                    after_nums
                } else {
                    let mut combined = parse_money_tokens_in_line(&raw_line[..idx]);
                    combined.extend(after_nums);
                    combined
                }
            } else {
                parse_money_tokens_in_line(raw_line)
            };
            if nums.len() >= 2 {
                // Common invoice row layouts:
                //   PART  <qty>  <unit_price>  <line_total>
                //   PART  <qty> @ <unit_price>
                //   <qty> x PART @ <unit_price>
                let qty = nums[0].1;
                let unit_price = nums[1].1;
                let amount = nums
                    .get(2)
                    .map(|(_, d)| *d)
                    .filter(|d| (*d - (qty * unit_price)).abs() <= Decimal::new(5, 2));
                if qty > Decimal::ZERO && unit_price > Decimal::ZERO {
                    lines.push(ExtractedUnstructuredLine {
                        line_no: next_line_no,
                        po_line_no: Some(po_line.line_no),
                        part_id: Some(po_line.part_id.clone()),
                        qty,
                        unit_price,
                        amount,
                    });
                    next_line_no += 1;
                }
            }
        }
    }

    if extracted.total.is_none() && extracted.subtotal.is_none() && lines.is_empty() {
        warnings.push(
            "could not extract monetary total or itemized lines from document text".to_string(),
        );
    }

    ExtractedUnstructuredInvoice {
        invoice_id,
        po_id,
        vendor_id: extract_labeled_token(text, &["vendor id", "vendor_id", "supplier id"])
            .map(VendorId::new),
        vendor_name: extracted.vendor,
        vendor_tax_id: extract_labeled_token(text, &["tax id", "tin:", "vat id", "rfc:"]),
        invoice_date: extracted.date.unwrap_or(posting_date),
        currency,
        fx_rate: None,
        lines,
        subtotal: extracted.subtotal,
        total: extracted.total,
        explicit_qty_hint,
        warnings,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_unstructured_invoice_match(
    company: &CompanyCode,
    plant: Option<&PlantId>,
    functional_currency: Currency,
    posting_date: NaiveDate,
    tolerance: &MatchTolerance,
    format_label: &str,
    validator: &str,
    parsed: ExtractedUnstructuredInvoice,
    purchase_orders: &[PurchaseOrder],
    po_id_hint: Option<&str>,
    vendor_id_override: Option<&VendorId>,
    vendor_tax_id_map: &BTreeMap<String, VendorId>,
    vendor_name_map: &BTreeMap<String, VendorId>,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &bomcad_erp_core::Actor,
) -> Result<InvoiceMatchCopilotReport, ApiV2Err> {
    let effective_po_id = po_id_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| parsed.po_id.clone())
        .or_else(|| {
            if purchase_orders.len() == 1 {
                Some(purchase_orders[0].id.clone())
            } else {
                None
            }
        });

    let matched_po = effective_po_id.as_deref().and_then(|pid| {
        purchase_orders
            .iter()
            .find(|po| po.id.eq_ignore_ascii_case(pid))
    });

    let resolved_vendor = vendor_id_override
        .cloned()
        .or_else(|| parsed.vendor_id.clone())
        .or_else(|| {
            parsed
                .vendor_tax_id
                .as_deref()
                .and_then(|t| vendor_tax_id_map.get(&t.trim().to_ascii_uppercase()).cloned())
        })
        .or_else(|| {
            parsed.vendor_name.as_deref().and_then(|vn| {
                let u = vn.trim().to_ascii_uppercase();
                vendor_name_map.get(&u).cloned().or_else(|| {
                    vendor_name_map
                        .iter()
                        .find(|(k, _)| u.contains(k.as_str()) || k.contains(u.as_str()))
                        .map(|(_, vid)| vid.clone())
                })
            })
        })
        .or_else(|| matched_po.map(|po| po.vendor_id.clone()));

    let mut block_reasons = Vec::new();
    let mut guidance = Vec::new();

    if matched_po.is_none() {
        block_reasons.push(match &effective_po_id {
            Some(pid) => format!("Purchase Order '{pid}' was not found in live MasterStore, EventStore, or Books POs"),
            None => "no Purchase Order reference found on invoice and no po_id hint supplied".to_string(),
        });
        guidance.push(
            "Verify the PO number or supply `po_id` so the invoice can be 3-way matched against a live PO and goods receipt."
                .to_string(),
        );
    }

    let invoice_currency = parsed
        .currency
        .or_else(|| matched_po.map(|po| po.currency))
        .unwrap_or(functional_currency);

    // Resolve `VendorInvoiceLine`s from explicit itemized lines OR extracted header subtotal/total.
    let mut vi_lines: Vec<VendorInvoiceLine> = Vec::new();
    if let Some(po) = matched_po {
        if !parsed.lines.is_empty() {
            for (idx, l) in parsed.lines.iter().enumerate() {
                let po_line = l
                    .po_line_no
                    .and_then(|n| po.lines.iter().find(|pl| pl.line_no == n))
                    .or_else(|| {
                        l.part_id
                            .as_ref()
                            .and_then(|pid| po.lines.iter().find(|pl| &pl.part_id == pid))
                    })
                    .or_else(|| po.lines.get(idx))
                    .or_else(|| po.lines.first());
                let (po_line_no, part_id) = match po_line {
                    Some(pl) => (
                        l.po_line_no.unwrap_or(pl.line_no),
                        l.part_id.clone().unwrap_or_else(|| pl.part_id.clone()),
                    ),
                    None => (
                        l.po_line_no.unwrap_or(l.line_no),
                        l.part_id
                            .clone()
                            .unwrap_or_else(|| PartId::new(format!("LINE-{}", l.line_no))),
                    ),
                };
                vi_lines.push(VendorInvoiceLine {
                    line_no: l.line_no,
                    po_line_no,
                    part_id,
                    invoiced_qty: l.qty,
                    invoiced_unit_price: l.unit_price,
                    invoiced_amount: l.amount,
                });
            }
        } else if let Some(doc_amount) = parsed.subtotal.or(parsed.total).filter(|a| *a > Decimal::ZERO) {
            if po.lines.len() == 1 {
                let pl = &po.lines[0];
                let qty = parsed
                    .explicit_qty_hint
                    .unwrap_or_else(|| {
                        if pl.received_qty > Decimal::ZERO {
                            pl.received_qty
                        } else {
                            pl.ordered_qty
                        }
                    })
                    .max(Decimal::ONE);
                let unit_price = (doc_amount / qty).round_dp(6);
                vi_lines.push(VendorInvoiceLine {
                    line_no: 1,
                    po_line_no: pl.line_no,
                    part_id: pl.part_id.clone(),
                    invoiced_qty: qty,
                    invoiced_unit_price: unit_price,
                    invoiced_amount: Some(doc_amount),
                });
            } else if !po.lines.is_empty() {
                let active_lines: Vec<(&PoLine, Decimal)> = po
                    .lines
                    .iter()
                    .filter_map(|pl| {
                        let q = if pl.received_qty > Decimal::ZERO {
                            pl.received_qty
                        } else {
                            pl.ordered_qty
                        };
                        (q > Decimal::ZERO).then_some((pl, q))
                    })
                    .collect();
                let expected_sum: Decimal = active_lines
                    .iter()
                    .map(|(pl, q)| Money::new(*q * pl.unit_price, invoice_currency).rounded().amount)
                    .sum();
                let ratio = if expected_sum > Decimal::ZERO {
                    doc_amount / expected_sum
                } else {
                    Decimal::ONE
                };
                for (idx, (pl, q)) in active_lines.iter().enumerate() {
                    let up = if (doc_amount - expected_sum).abs() <= Decimal::new(1, 2) {
                        pl.unit_price
                    } else {
                        (pl.unit_price * ratio).round_dp(6)
                    };
                    let amt = if idx + 1 == active_lines.len() && (doc_amount - expected_sum).abs() > Decimal::new(1, 2) {
                        let prev: Decimal = vi_lines
                            .iter()
                            .map(|vl| {
                                vl.invoiced_amount.unwrap_or_else(|| {
                                    Money::new(
                                        vl.invoiced_qty * vl.invoiced_unit_price,
                                        invoice_currency,
                                    )
                                    .rounded()
                                    .amount
                                })
                            })
                            .sum();
                        Some((doc_amount - prev).max(Decimal::ZERO))
                    } else {
                        Some(Money::new(*q * up, invoice_currency).rounded().amount)
                    };
                    vi_lines.push(VendorInvoiceLine {
                        line_no: (idx + 1) as u32,
                        po_line_no: pl.line_no,
                        part_id: pl.part_id.clone(),
                        invoiced_qty: *q,
                        invoiced_unit_price: up,
                        invoiced_amount: amt,
                    });
                }
            }
        } else {
            block_reasons.push(
                "invoice did not contain extractable line items or a positive monetary total"
                    .to_string(),
            );
            guidance.push(
                "Upload a searchable PDF, supply structured line items, or review manually in Books AP."
                    .to_string(),
            );
        }
    }

    let validation = ValidationReport {
        valid: block_reasons.is_empty(),
        validator: validator.to_string(),
        errors: Vec::new(),
        warnings: parsed.warnings,
    };

    let mut match_result_opt: Option<ThreeWayMatchResult> = None;
    if let (Some(po), Some(vid)) = (matched_po, resolved_vendor.clone())
        && !vi_lines.is_empty()
    {
        let vi = VendorInvoice {
            invoice_id: parsed.invoice_id.clone(),
            company: company.clone(),
            vendor_id: vid,
            po_id: po.id.clone(),
            invoice_date: parsed.invoice_date,
            posting_date,
            currency: invoice_currency,
            functional_currency,
            fx_rate_to_functional: parsed.fx_rate.unwrap_or(po.fx_rate_to_functional),
            lines: vi_lines,
        };
        let mres =
            three_way_match(po, &vi, tolerance, &actor.id).map_err(map_erp_err_v2)?;
        match &mres {
            ThreeWayMatchResult::Matched {
                lines,
                journal_entry,
            }
            | ThreeWayMatchResult::MatchedWithVariance {
                lines,
                journal_entry,
                ..
            } => {
                let total_ppv = match &mres {
                    ThreeWayMatchResult::MatchedWithVariance { total_ppv, .. } => *total_ppv,
                    _ => Money::zero(vi.currency),
                };
                let has_variance =
                    matches!(&mres, ThreeWayMatchResult::MatchedWithVariance { .. });
                journal_entry.validate_balanced().map_err(map_erp_err_v2)?;
                let mut total_invoice = Money::zero(vi.currency);
                let mut total_gr_ir = Money::zero(vi.currency);
                for l in lines {
                    total_invoice = total_invoice
                        .checked_add(l.invoice_amount)
                        .map_err(map_erp_err_v2)?;
                    total_gr_ir = total_gr_ir
                        .checked_add(l.gr_ir_clearing_amount)
                        .map_err(map_erp_err_v2)?;
                }
                total_invoice = total_invoice.rounded();
                total_gr_ir = total_gr_ir.rounded();
                let outcome_label = if has_variance {
                    "matched_with_variance"
                } else {
                    "matched"
                };
                let mut scoped_je = journal_entry.clone();
                if scoped_je.id == format!("JE-INV-{}", vi.invoice_id) {
                    scoped_je.id = format!("JE-INV-{}-{}", vi.vendor_id, vi.invoice_id);
                }
                let evidence = json!({
                    "format": format_label,
                    "invoice_id": &vi.invoice_id,
                    "po_id": &vi.po_id,
                    "vendor_id": &vi.vendor_id,
                    "seller_name": &parsed.vendor_name,
                    "validation": &validation,
                    "tolerance": tolerance,
                    "match_outcome": outcome_label,
                    "lines": lines,
                    "total_invoice_amount": total_invoice,
                    "total_gr_ir_amount": total_gr_ir,
                    "total_ppv": total_ppv,
                    "journal_entry_preview": &scoped_je,
                });
                let prop = queue
                    .propose(
                        store,
                        actor,
                        ProposalRequest {
                            id: None,
                            copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                            company: company.clone(),
                            plant: plant.cloned(),
                            title: format!(
                                "Post AP Invoice {} (PO {}, {})",
                                vi.invoice_id, vi.po_id, total_invoice
                            ),
                            summary: format!(
                                "Extracted {} invoice '{}' via {} and 3-way matched against PO '{}' ({}): DR GR/IR {} + PPV {} / CR AP {} (balanced journal '{}').",
                                format_label,
                                vi.invoice_id,
                                validator,
                                vi.po_id,
                                outcome_label,
                                total_gr_ir,
                                total_ppv,
                                total_invoice,
                                scoped_je.id,
                            ),
                            severity: if has_variance {
                                ProposalSeverity::Warning
                            } else {
                                ProposalSeverity::Info
                            },
                            required_human_roles: vec![Role::Accountant],
                            evidence,
                            action_payload: ProposalAction::PostApInvoice {
                                invoice_id: vi.invoice_id.clone(),
                                po_id: vi.po_id.clone(),
                                vendor_id: vi.vendor_id.clone(),
                                format: format_label.to_string(),
                                total_invoice_amount: total_invoice,
                                total_gr_ir_amount: total_gr_ir,
                                total_ppv,
                                fiscal_uuid: None,
                                journal_entry_preview: Box::new(scoped_je),
                                vendor_invoice: Box::new(vi.clone()),
                            },
                        },
                    )
                    .map_err(map_erp_err_v2)?;
                return Ok(InvoiceMatchCopilotReport {
                    format: format_label.to_string(),
                    invoice_id: vi.invoice_id,
                    po_id: Some(vi.po_id),
                    fiscal_uuid: None,
                    validation,
                    match_result: Some(mres),
                    approved_for_posting_proposal: true,
                    proposal: prop,
                });
            }
            ThreeWayMatchResult::Blocked { .. } => {
                match_result_opt = Some(mres);
            }
        }
    }

    // Blocked or unmatchable invoice: build structured `BlockInvoiceException` report.
    let mut line_discrepancies = Vec::new();
    if let Some(ThreeWayMatchResult::Blocked { reasons, lines }) = &match_result_opt {
        for r in reasons {
            block_reasons.push(r.to_string());
        }
        for d in lines {
            if !d.price_variance.is_zero() || d.invoiced_qty > d.cumulative_received_qty {
                line_discrepancies.push(InvoiceLineDiscrepancy {
                    invoice_line_no: d.invoice_line_no,
                    po_line_no: d.po_line_no,
                    part_id: d.part_id.clone(),
                    received_qty: d.cumulative_received_qty,
                    invoiced_qty: d.invoiced_qty,
                    po_unit_price: d.po_unit_price,
                    invoiced_unit_price: d.invoiced_unit_price,
                    price_variance: d.price_variance,
                    issue: format!(
                        "line variance {} (PO price {} vs invoiced {}; received {} vs invoiced {})",
                        d.price_variance,
                        d.po_unit_price,
                        d.invoiced_unit_price,
                        d.cumulative_received_qty,
                        d.invoiced_qty,
                    ),
                });
            }
        }
    }
    if guidance.is_empty() {
        guidance.push(
            "Review price/quantity variance against PO and Goods Receipts before releasing AP payment hold."
                .to_string(),
        );
    }
    let summary = format!(
        "BLOCKED {} invoice '{}' against PO '{}': 3-way match failed with {} exception(s).",
        format_label,
        parsed.invoice_id,
        effective_po_id.as_deref().unwrap_or("UNLINKED"),
        block_reasons.len()
    );
    let evidence = json!({
        "format": format_label,
        "invoice_id": &parsed.invoice_id,
        "po_id": &effective_po_id,
        "seller_name": &parsed.vendor_name,
        "validation": &validation,
        "match_result": &match_result_opt,
        "match_block_reasons": &block_reasons,
        "line_discrepancies": &line_discrepancies,
        "remediation_guidance": &guidance,
    });
    let prop = queue
        .propose(
            store,
            actor,
            ProposalRequest {
                id: None,
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: company.clone(),
                plant: plant.cloned(),
                title: format!(
                    "Block Invoice Exception: {} ({})",
                    parsed.invoice_id, format_label
                ),
                summary,
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Accountant, Role::Buyer],
                evidence,
                action_payload: ProposalAction::BlockInvoiceException {
                    invoice_id: parsed.invoice_id.clone(),
                    po_id: effective_po_id.clone(),
                    vendor_id: resolved_vendor,
                    format: format_label.to_string(),
                    schema_valid: validation.valid,
                    schema_errors: validation.errors.clone(),
                    match_block_reasons: block_reasons,
                    line_discrepancies,
                    remediation_guidance: guidance,
                },
            },
        )
        .map_err(map_erp_err_v2)?;

    Ok(InvoiceMatchCopilotReport {
        format: format_label.to_string(),
        invoice_id: parsed.invoice_id,
        po_id: effective_po_id,
        fiscal_uuid: None,
        validation,
        match_result: match_result_opt,
        approved_for_posting_proposal: false,
        proposal: prop,
    })
}

/// `POST /api/v2/tenants/{tenant}/analyzers/invoice-match`
///
/// Validates XRechnung UBL 2.1 XML / SAT CFDI 4.0 XML / ANSI X12 `810` / SAP IDoc `INVOIC02` OR
/// extracts PDF / plain-text / JSON supplier invoices and runs deterministic PO <-> GR <-> Invoice
/// 3-way matching against live `EventStore`, `MasterStore`, and `Books` Purchase Orders.
pub async fn post_analyze_invoice_match(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req_body: InvoiceMatchAnalyzerBody = parse_json_body(&body)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    let plant = req_body
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    enforce_tenant_read(&principal, &company)?;
    if req_body.stage_proposals {
        principal
            .authorize_plant(&company, plant.as_ref(), Permission::WriteDraft)
            .map_err(map_erp_err_v2)?;
    }

    let company_rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let functional_currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);
    let plants = list_all_master::<PlantRecord>(&db, &company)?;
    let default_plant = plant
        .clone()
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    let resolved_input = resolve_incoming_invoice(&req_body)?;
    let hydrated_pos = hydrate_live_purchase_orders(
        &db,
        &company,
        &default_plant,
        functional_currency,
        &principal.actor,
    )?;

    let mut vendor_tax_id_map = BTreeMap::new();
    let mut vendor_name_map = hydrated_pos.vendor_name_map;
    for v in list_all_master::<VendorRecord>(&db, &company)? {
        if let Some(tin) = v.tax_id_tin.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            vendor_tax_id_map.insert(tin.to_ascii_uppercase(), v.id.clone());
        }
        if !v.name.trim().is_empty() {
            vendor_name_map.insert(v.name.trim().to_ascii_uppercase(), v.id);
        }
    }

    let price_pct = parse_opt_decimal(req_body.price_tolerance_pct.as_ref(), "price_tolerance_pct")?
        .unwrap_or(Decimal::ZERO);
    let qty_pct = parse_opt_decimal(req_body.qty_tolerance_pct.as_ref(), "qty_tolerance_pct")?
        .unwrap_or(Decimal::ZERO);
    let tolerance = MatchTolerance::new(qty_pct, price_pct, Decimal::ZERO).map_err(map_erp_err_v2)?;

    let posting_date = parse_opt_date(req_body.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let vendor_id_override = req_body
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new);

    // Run deterministic analysis in an isolated memory store so pure analysis never mutates state.
    let isolated_store = InMemoryEventStore::new();
    let mut isolated_queue = ApprovalQueue::new();
    // Use an analysis actor carrying WriteDraft scoped strictly to principal's companies/plants.
    let mut analysis_actor = principal.actor.clone();
    if !analysis_actor.has_permission(Permission::WriteDraft) {
        analysis_actor.roles.push(Role::Agent);
    }

    let (reports, detected_format, extracted_text_preview) = match resolved_input {
        ResolvedInvoiceInput::StructuredWire {
            payload,
            detected_format,
        } => {
            let match_req = InvoiceMatchRequest {
                company: company.clone(),
                plant: plant.clone(),
                functional_currency,
                posting_date,
                tolerance,
                payload,
                purchase_orders: hydrated_pos.orders,
                po_id_hint: req_body.po_id_hint,
                vendor_id_override,
                vendor_tax_id_map,
                fx_rate_override: None,
            };
            let reps = run_invoice_match_copilot_x12_batch(
                &match_req,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )
            .map_err(map_erp_err_v2)?;
            (reps, detected_format, None)
        }
        ResolvedInvoiceInput::Json {
            value,
            detected_format,
        } => {
            let parsed = parse_json_invoice(&value, posting_date)?;
            let rep = evaluate_unstructured_invoice_match(
                &company,
                plant.as_ref(),
                functional_currency,
                posting_date,
                &tolerance,
                &detected_format,
                "json_invoice_parser",
                parsed,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
                vendor_id_override.as_ref(),
                &vendor_tax_id_map,
                &vendor_name_map,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )?;
            (vec![rep], detected_format, None)
        }
        ResolvedInvoiceInput::PlainText {
            text,
            detected_format,
            validator,
        } => {
            let preview: String = text.chars().take(500).collect();
            let parsed = parse_plain_text_invoice(
                &text,
                req_body.filename.as_deref(),
                posting_date,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
            );
            let rep = evaluate_unstructured_invoice_match(
                &company,
                plant.as_ref(),
                functional_currency,
                posting_date,
                &tolerance,
                &detected_format,
                &validator,
                parsed,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
                vendor_id_override.as_ref(),
                &vendor_tax_id_map,
                &vendor_name_map,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )?;
            (vec![rep], detected_format, Some(preview))
        }
    };

    let mut staged_proposals: Vec<ProposalRecord> = Vec::new();
    if req_body.stage_proposals && !reports.is_empty() {
        let ctx = build_live_verification_context(&db, &company)?;
        let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
        let co_tok = sanitize_token(company.as_str());

        for rep in &reports {
            let inv_tok = sanitize_token(&rep.invoice_id);
            let (area, kind, prop_id, title, summary, roles, payload_val) =
                match &rep.proposal.action_payload {
                    ProposalAction::PostApInvoice {
                        invoice_id,
                        po_id,
                        vendor_id,
                        format,
                        total_invoice_amount,
                        vendor_invoice,
                        ..
                    } => {
                        let lines: Vec<Value> = vendor_invoice
                            .lines
                            .iter()
                            .map(|l| {
                                json!({
                                    "part_id": l.part_id,
                                    "quantity": l.invoiced_qty.to_string(),
                                    "unit_cost": l.invoiced_unit_price.to_string(),
                                    "description": format!("Matched PO {po_id} line {}", l.po_line_no),
                                })
                            })
                            .collect();
                        (
                            WorkspaceArea::Books,
                            "vendor_bill".to_string(),
                            format!("PROP-INV-POST-{co_tok}-{inv_tok}"),
                            format!("Post Matched Vendor Bill {invoice_id} (PO {po_id})"),
                            rep.proposal.summary.clone(),
                            vec![Role::Accountant, Role::Admin],
                            json!({
                                "bill_id": invoice_id,
                                "po_id": po_id,
                                "vendor_id": vendor_id,
                                "format": format,
                                "date": posting_date.to_string(),
                                "currency": total_invoice_amount.currency.as_str(),
                                "total_amount": total_invoice_amount.amount.to_string(),
                                "fiscal_uuid": rep.fiscal_uuid,
                                "lines": lines,
                            }),
                        )
                    }
                    ProposalAction::BlockInvoiceException {
                        invoice_id,
                        po_id,
                        vendor_id,
                        format,
                        schema_valid,
                        schema_errors,
                        match_block_reasons,
                        line_discrepancies,
                        remediation_guidance,
                    } => (
                        WorkspaceArea::Operations,
                        "invoice_three_way_block".to_string(),
                        format!("PROP-INV-BLK-{co_tok}-{inv_tok}"),
                        format!("Block Supplier Invoice {invoice_id} (3-Way Match Exception)"),
                        rep.proposal.summary.clone(),
                        vec![Role::Accountant, Role::Buyer, Role::Admin],
                        json!({
                            "invoice_id": invoice_id,
                            "po_id": po_id,
                            "vendor_id": vendor_id,
                            "format": format,
                            "schema_valid": schema_valid,
                            "schema_errors": schema_errors,
                            "match_block_reasons": match_block_reasons,
                            "line_discrepancies": line_discrepancies,
                            "remediation_guidance": remediation_guidance,
                        }),
                    ),
                    _ => continue,
                };

            let prop = bus
                .propose_idempotent(
                    db.as_ref(),
                    &principal.actor,
                    StageProposalRequest {
                        id: Some(prop_id),
                        area,
                        kind,
                        company: company.clone(),
                        plant: plant.clone(),
                        title,
                        summary,
                        source: ProposalSource::DeterministicAnalyzer,
                        required_roles: roles,
                        payload: payload_val,
                        tenant_slug: Some(tenant.clone()),
                    },
                    &ctx,
                )
                .map_err(map_erp_err_v2)?;
            staged_proposals.push(prop);
        }

        if !staged_proposals.is_empty() {
            state.publish_tenant_event(
                &tenant,
                json!({
                    "kind": "analyzer.invoice_match.proposals_staged",
                    "company": company.as_str(),
                    "staged_count": staged_proposals.len(),
                    "proposal_ids": staged_proposals.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                    "actor": principal.actor.id,
                }),
            );
        }
    }

    let matched_count = reports
        .iter()
        .filter(|r| r.approved_for_posting_proposal)
        .count();
    let blocked_count = reports.len() - matched_count;

    ok_v2(json!({
        "analyzer": "invoice_three_way_match",
        "company": company.as_str(),
        "detected_format": detected_format,
        "extracted_text_preview": extracted_text_preview,
        "invoices_analyzed": reports.len(),
        "matched_count": matched_count,
        "blocked_count": blocked_count,
        "reports": reports,
        "staged_proposals": staged_proposals,
    }))
}

// ============================================================================
// 3. POST /api/v2/tenants/{tenant}/analyzers/sap-audit
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct SapAuditAnalyzerBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default, alias = "as_of_date")]
    pub as_of: Option<String>,
    #[serde(default)]
    pub s4_extract: Option<S4Extract>,
    #[serde(default)]
    pub b1_extracts: Vec<B1Extract>,
    #[serde(default)]
    pub stage_proposals: bool,
}

fn hydrate_live_s4_from_tenant(
    db: &TenantDb,
    company: &CompanyCode,
    actor: &bomcad_erp_core::Actor,
) -> Result<S4Extract, ApiV2Err> {
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);

    let company_rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);
    s4.companies.insert(company.clone(), currency);

    let plants = list_all_master::<PlantRecord>(db, company)?;
    let default_plant = plants
        .first()
        .map(|p| p.plant_id.clone())
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));
    for pl in &plants {
        if actor.can_access_scope(company, Some(&pl.plant_id)) {
            s4.plant_to_company
                .insert(pl.plant_id.clone(), company.clone());
        }
    }
    if s4.plant_to_company.is_empty() && actor.can_access_scope(company, Some(&default_plant)) {
        s4.plant_to_company
            .insert(default_plant.clone(), company.clone());
    }

    let items = list_all_master::<ItemRecord>(db, company)?;
    for item in &items {
        let mtart = match item.kind {
            ItemKind::Manufactured => "FERT",
            ItemKind::Phantom => "HALB",
            ItemKind::Purchased | ItemKind::RawBarStock => "ROH",
            ItemKind::Service | ItemKind::NonInventory => "DIEN",
        };
        s4.mara.push(MaraRow {
            matnr: item.id.as_str().to_string(),
            mtart: mtart.to_string(),
            meins: item.base_unit.code().to_ascii_uppercase(),
            maktx: item.name.clone(),
            brgew: Decimal::ZERO,
            gewei: "KG".to_string(),
        });
        if item.plant_mrp.is_empty() {
            if actor.can_access_scope(company, Some(&default_plant)) {
                s4.marc.push(MarcRow {
                    matnr: item.id.as_str().to_string(),
                    werks: default_plant.as_str().to_string(),
                    dismm: "PD".to_string(),
                    plifz: 5,
                    eisbe: Decimal::ZERO,
                    beskz: if matches!(item.kind, ItemKind::Manufactured | ItemKind::Phantom) {
                        "E".to_string()
                    } else {
                        "F".to_string()
                    },
                    sobsl: String::new(),
                });
            }
        } else {
            for (pl_str, settings) in &item.plant_mrp {
                let pl = PlantId::new(pl_str);
                if !actor.can_access_scope(company, Some(&pl)) {
                    continue;
                }
                s4.plant_to_company.entry(pl).or_insert_with(|| company.clone());
                let sobsl = match settings.special_procurement {
                    SpecialProcurement::Phantom50 => "50",
                    SpecialProcurement::StoTransfer40 => "40",
                    SpecialProcurement::Subcontract30 => "30",
                    SpecialProcurement::None => "",
                };
                s4.marc.push(MarcRow {
                    matnr: item.id.as_str().to_string(),
                    werks: pl_str.clone(),
                    dismm: format!("{:?}", settings.mrp_type),
                    plifz: settings.lead_time_days,
                    eisbe: settings.safety_stock,
                    beskz: if matches!(item.kind, ItemKind::Manufactured | ItemKind::Phantom) {
                        "E".to_string()
                    } else {
                        "F".to_string()
                    },
                    sobsl: sobsl.to_string(),
                });
            }
        }
    }

    let boms = list_all_master::<BomRecord>(db, company)?;
    for bom in &boms {
        if !actor.can_access_scope(company, Some(&bom.plant_id)) {
            continue;
        }
        s4.stko.push(StkoRow {
            stlnr: bom.id.clone(),
            matnr: bom.parent_item_id.as_str().to_string(),
            werks: bom.plant_id.as_str().to_string(),
            stlan: "1".to_string(),
            stlal: if bom.alt_bom.trim().is_empty() {
                "01".to_string()
            } else {
                bom.alt_bom.clone()
            },
            bmeng: if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            },
            bmein: "EA".to_string(),
            datuv: bom.valid_from,
            datub: bom.valid_to,
        });
        for (idx, line) in bom.lines.iter().enumerate() {
            s4.stpo.push(StpoRow {
                stlnr: bom.id.clone(),
                matnr: bom.parent_item_id.as_str().to_string(),
                idnrk: line.component_item_id.as_str().to_string(),
                menge: line.qty_per,
                meins: line.unit.code().to_ascii_uppercase(),
                dumps: if line.is_phantom {
                    "X".to_string()
                } else {
                    String::new()
                },
                datuv: bom.valid_from,
                datub: bom.valid_to,
                posnr: format!("{:04}", (idx + 1) * 10),
                werks: bom.plant_id.as_str().to_string(),
            });
        }
    }

    let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO || !actor.can_access_scope(company, Some(&pos.key.plant)) {
            continue;
        }
        let (labst, insme, speme) = match pos.key.bucket {
            StockBucket::Unrestricted => (pos.on_hand, Decimal::ZERO, Decimal::ZERO),
            StockBucket::Quarantine => (Decimal::ZERO, pos.on_hand, Decimal::ZERO),
            StockBucket::Blocked => (Decimal::ZERO, Decimal::ZERO, pos.on_hand),
            _ => continue,
        };
        s4.mard.push(MardRow {
            matnr: pos.key.part_id.as_str().to_string(),
            werks: pos.key.plant.as_str().to_string(),
            lgort: pos.key.storage_location.as_str().to_string(),
            labst,
            insme,
            speme,
        });
    }

    Ok(s4)
}

fn filter_anomalies_for_actor(
    anomalies: Vec<ShadowAnomaly>,
    actor: &bomcad_erp_core::Actor,
) -> Vec<ShadowAnomaly> {
    if actor.allowed_companies.is_empty() && actor.allowed_plants.is_empty() {
        return anomalies;
    }
    anomalies
        .into_iter()
        .filter(|a| {
            !a.entities.is_empty()
                && a.entities
                    .iter()
                    .all(|co| actor.can_access_scope(co, None))
        })
        .collect()
}

/// `POST /api/v2/tenants/{tenant}/analyzers/sap-audit`
///
/// Dual-SAP (`S/4HANA` + `Business One`) deterministic shadow auditor over live tenant master/stock
/// data and/or caller-supplied SAP extracts.
pub async fn post_analyze_sap_audit(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req_body: SapAuditAnalyzerBody = if body.is_empty() {
        SapAuditAnalyzerBody::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    principal
        .authorize(&company, Permission::RunSimulation)
        .map_err(map_erp_err_v2)?;
    if req_body.stage_proposals {
        principal
            .authorize(&company, Permission::WriteDraft)
            .map_err(map_erp_err_v2)?;
    }

    let as_of = parse_opt_date(req_body.as_of.as_deref(), "as_of")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let snapshot_id = req_body
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("TENANT-{}-{}", sanitize_token(&tenant), as_of.format("%Y%m%d")));

    let mut landscape = SapLandscapeSnapshot::new(snapshot_id.clone(), as_of);
    if let Some(s4) = req_body.s4_extract {
        // Scope check supplied S/4 extract companies.
        for co in s4.companies.keys() {
            enforce_tenant_read(&principal, co)?;
        }
        landscape.s4_extracts.push(s4);
    } else {
        landscape
            .s4_extracts
            .push(hydrate_live_s4_from_tenant(&db, &company, &principal.actor)?);
    }
    for b1 in req_body.b1_extracts {
        enforce_tenant_read(&principal, &b1.company_code)?;
        landscape.b1_extracts.push(b1);
    }

    // Run real dual-SAP shadow audit (prefer full federation + audit; fall back to pure shadow audit
    // if dirty data blocks federation so all anomalies still surface).
    let shadow_store = InMemoryEventStore::new();
    let (raw_anomalies, summary, federated_events) =
        match federate_and_audit(&landscape, &shadow_store) {
            Ok(fed) => (fed.anomalies, fed.summary, shadow_store.latest_seq().ok()),
            Err(_) => {
                let audit = run_shadow_audit(&landscape);
                (audit.anomalies, audit.summary, None)
            }
        };

    let anomalies = filter_anomalies_for_actor(raw_anomalies, &principal.actor);

    let mut staged_proposals: Vec<ProposalRecord> = Vec::new();
    if req_body.stage_proposals && !anomalies.is_empty() {
        let isolated_store = InMemoryEventStore::new();
        let mut isolated_queue = ApprovalQueue::new();
        let repair_report = run_sap_repair_from_anomalies(
            &anomalies,
            &landscape,
            &mut isolated_queue,
            &isolated_store,
            &principal.actor,
        )
        .map_err(map_erp_err_v2)?;

        let ctx = build_live_verification_context(&db, &company)?;
        let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
        let snap_tok = sanitize_token(&snapshot_id);

        for (idx, ap) in repair_report.proposals.iter().enumerate() {
            let prop_id = format!(
                "PROP-SAP-{snap_tok}-{}-{:02}",
                sanitize_token(ap.company.as_str()),
                idx + 1
            );
            let mut action_val =
                serde_json::to_value(&ap.action_payload).unwrap_or_else(|_| json!({}));
            if let Some(obj) = action_val.as_object_mut() {
                obj.entry("record_id".to_string())
                    .or_insert_with(|| Value::String(ap.id.clone()));
                obj.insert("evidence".to_string(), ap.evidence.clone());
            }
            let prop = bus
                .propose_idempotent(
                    db.as_ref(),
                    &principal.actor,
                    StageProposalRequest {
                        id: Some(prop_id),
                        area: WorkspaceArea::Operations,
                        kind: "sap_repair".to_string(),
                        company: ap.company.clone(),
                        plant: ap.plant.clone(),
                        title: ap.title.clone(),
                        summary: ap.summary.clone(),
                        source: ProposalSource::DeterministicAnalyzer,
                        required_roles: ap.required_human_roles.clone(),
                        payload: action_val,
                        tenant_slug: Some(tenant.clone()),
                    },
                    &ctx,
                )
                .map_err(map_erp_err_v2)?;
            staged_proposals.push(prop);
        }

        if !staged_proposals.is_empty() {
            state.publish_tenant_event(
                &tenant,
                json!({
                    "kind": "analyzer.sap_audit.proposals_staged",
                    "company": company.as_str(),
                    "snapshot_id": snapshot_id,
                    "staged_count": staged_proposals.len(),
                    "proposal_ids": staged_proposals.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                    "actor": principal.actor.id,
                }),
            );
        }
    }

    ok_v2(json!({
        "analyzer": "sap_shadow_audit",
        "snapshot_id": snapshot_id,
        "as_of": as_of.to_string(),
        "federated_events": federated_events,
        "summary": summary,
        "anomalies_count": anomalies.len(),
        "anomalies": anomalies,
        "staged_proposals": staged_proposals,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use bomcad_erp_core::{Actor, Qty, Revision, WbsId};
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
    use bomcad_master::{
        BomLineRecord, PlantMrpSettings, PoLineRecord, SalesOrderLineRecord, SalesOrderRecord,
        SalesOrderStatus,
    };
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize JSON"))
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).expect("req"))
            .await
            .expect("oneshot");
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("bytes");
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!("invalid JSON ({status}): {e}: {}", String::from_utf8_lossy(&bytes))
        });
        (status, parsed)
    }

    #[tokio::test]
    async fn v2_analyzers_shortage_zero_fabrication_and_sap_audit_live() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st_t, created_t) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &auth)],
            Some(&json!({
                "slug": "honest-mfg",
                "legal_name": "Honest Mfg Inc.",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{created_t}");

        let db = state.open_tenant_for_master("honest-mfg").expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 5).unwrap();

        db.with_writer_tx(|tx| {
            let mut assy_mrp = BTreeMap::new();
            assy_mrp.insert(
                "US-01".to_string(),
                PlantMrpSettings {
                    lead_time_days: 2,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PUMP-ASM"),
                    company: CompanyCode::new("US01"),
                    sku: "PUMP-ASM".into(),
                    name: "Pump Assembly".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(500),
                    default_sell_price: Decimal::from(900),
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
                    plant_mrp: assy_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            let mut seal_mrp = BTreeMap::new();
            seal_mrp.insert(
                "US-01".to_string(),
                PlantMrpSettings {
                    lead_time_days: 20,
                    preferred_vendor_id: Some(VendorId::new("V-SEAL-CO")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("SEAL-KIT"),
                    company: CompanyCode::new("US01"),
                    sku: "SEAL-KIT".into(),
                    name: "Viton Seal Kit".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(45),
                    default_sell_price: Decimal::ZERO,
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
                    plant_mrp: seal_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PUMP-ASM".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    parent_item_id: PartId::new("PUMP-ASM"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("SEAL-KIT"),
                        qty_per: Decimal::from(2),
                        unit: Unit::Ea,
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
                    }],
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-HONEST-1".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    customer_id: bomcad_erp_core::CustomerId::new("CUST-1"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_due),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("PUMP-ASM"),
                        description: "Pump".into(),
                        qty_ordered: Decimal::from(3),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(900),
                        requested_date: Some(d_due),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &PurchaseOrderRecord {
                    id: "PO-MATCH-1".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    vendor_id: VendorId::new("V-SEAL-CO"),
                    order_date: d_plan,
                    expected_date: Some(d_due),
                    currency: Currency::USD,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Received,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: PartId::new("SEAL-KIT"),
                        description: "Viton Seal Kit".into(),
                        unit_cost: Decimal::from(45),
                        unit: Unit::Ea,
                        qty_ordered: Decimal::from(4),
                        qty_received: Decimal::from(4),
                        require_mtr_cert: false,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: None,
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: None,
                    }],
                    landed_cost_charges: vec![],
                    required_date: None,
                    vendor_confirmed_date: None,
                    vendor_ack_status: None,
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed master");

        // Receive 100 SEAL-KIT into ProjectQStock at US-01 -> MUST be strictly excluded from unrestricted!
        let q_mov = MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "SEAL-KIT",
            Qty::each(100),
            Decimal::from(45),
            d_plan,
            "GR-Q",
        )
        .with_bucket(StockBucket::ProjectQStock(WbsId::new("WBS-999")));
        LedgerService::post_movement(
            db.as_ref(),
            &Actor::system_admin("local-owner"),
            &LedgerPolicy::new(Currency::USD),
            q_mov,
        )
        .expect("append ProjectQStock");

        // 1. Run Shortage Analyzer with stage_proposals: true -> detects real shortage (6 EA),
        //    excludes ProjectQStock, stages real V-SEAL-CO PO (ZERO ALT-FIT, ZERO 1.12x fake expedite!)
        let (st_sh, sh_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/honest-mfg/analyzers/shortage",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "plant": "US-01",
                "planning_date": "2026-06-01",
                "stage_proposals": true
            })),
        )
        .await;
        assert_eq!(st_sh, StatusCode::OK, "{sh_res}");
        assert_eq!(sh_res["data"]["excluded_project_q_stock_positions"], 1);
        assert_eq!(sh_res["data"]["report"]["shortages_analyzed"], 1);
        assert!(sh_res["data"]["report"]["verified_substitutes"].as_array().unwrap().is_empty());
        let dump = serde_json::to_string(&sh_res).unwrap();
        assert!(!dump.contains("ALT-FIT") && !dump.contains("ALT-CLASH"), "{dump}");
        assert!(!dump.contains("V-PRIMARY") && !dump.contains("VEND-EXPEDITE"), "{dump}");
        let staged = sh_res["data"]["report"]["staged_proposals"].as_array().unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0]["status"], "pending_approval");
        assert_eq!(staged[0]["payload"]["vendor_id"], "V-SEAL-CO");

        // 2. Run Invoice 3-Way Match Analyzer with real ANSI X12 810 against received PO-MATCH-1!
        let x12_810 = concat!(
            "ISA*00*          *00*          *ZZ*VSEAL          *ZZ*HONEST         *260602*1200*U*00401*000000001*0*P*:~",
            "GS*IN*VSEAL*HONEST*20260602*1200*1*X*004010~",
            "ST*810*0001~",
            "BIG*20260602*INV-X12-88**PO-MATCH-1~",
            "CUR*BY*USD~",
            "IT1*1*4*EA*45.00**VP*SEAL-KIT~",
            "TDS*18000~",
            "CTT*1~",
            "SE*7*0001~",
            "GE*1*1~",
            "IEA*1*000000001~"
        );
        let (st_im, im_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/honest-mfg/analyzers/invoice-match",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "format": "x12_810",
                "payload": x12_810,
                "po_id_hint": "PO-MATCH-1",
                "vendor_id": "V-SEAL-CO",
                "stage_proposals": true
            })),
        )
        .await;
        assert_eq!(st_im, StatusCode::OK, "{im_res}");
        assert_eq!(im_res["data"]["analyzer"], "invoice_three_way_match");
        assert_eq!(im_res["data"]["invoices_analyzed"], 1);
        assert_eq!(im_res["data"]["matched_count"], 1);
        assert_eq!(im_res["data"]["staged_proposals"].as_array().unwrap().len(), 1);

        // 3. Run SAP Shadow Audit against live tenant data -> clean 0-anomaly audit!
        let (st_sap, sap_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/honest-mfg/analyzers/sap-audit",
            &[("Authorization", &auth)],
            Some(&json!({ "company": "US01", "as_of": "2026-06-01" })),
        )
        .await;
        assert_eq!(st_sap, StatusCode::OK, "{sap_res}");
        assert_eq!(sap_res["data"]["analyzer"], "sap_shadow_audit");
    }

    fn encode_base64_for_test(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    fn build_minimal_pdf_bytes(lines: &[&str]) -> Vec<u8> {
        let mut stream = String::from("BT\n/F1 12 Tf\n");
        for l in lines {
            let escaped = l.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
            stream.push_str(&format!("({escaped}) Tj\nT*\n"));
        }
        stream.push_str("ET\n");
        let pdf = format!(
            "%PDF-1.4\n1 0 obj << /Length {} >>\nstream\n{}endstream\nendobj\n%%EOF\n",
            stream.len(),
            stream
        );
        pdf.into_bytes()
    }

    #[tokio::test]
    async fn v2_analyzers_pdf_books_po_json_invoice_and_multiplant_aps_shortage() {
        let state = Arc::new(V2State::open_in_temp(3481).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st_t, created_t) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &auth)],
            Some(&json!({
                "slug": "hybrid-books-mfg",
                "legal_name": "Hybrid Books Mfg LLC",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{created_t}");

        let db = state
            .open_tenant_for_master("hybrid-books-mfg")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 7, 3).unwrap();

        // Seed a Books PO (`books.po_created`) + Books Goods Receipt (`books.po_received`) directly
        // into `TenantDb`, PLUS a MasterStore PO (`PO-MSTR-1`) and multi-plant items/WC/routing!
        let books_po = BooksPurchaseOrder {
            po_id: "PO-BOOKS-101".into(),
            date: d_plan,
            vendor_id: "V-ACME".into(),
            vendor_name: "Acme Precision Supply".into(),
            part_id: PartId::new("BRKT-100"),
            description: "CNC Mounting Bracket".into(),
            quantity: Decimal::from(5),
            unit_price: Decimal::new(2450, 2),
            total_amount: Decimal::new(12250, 2),
            received_qty: Decimal::ZERO,
            status: "open".into(),
            lines: vec![bomcad_books::purchasing::BooksPoLine {
                line_no: 1,
                part_id: PartId::new("BRKT-100"),
                description: "CNC Mounting Bracket".into(),
                quantity: Decimal::from(5),
                unit: Unit::Ea,
                unit_cost: Decimal::new(2450, 2),
                line_total: Decimal::new(12250, 2),
                received_qty: Decimal::ZERO,
            }],
        };
        let books_gr = BooksGoodsReceipt {
            receipt_id: "GR-BOOKS-101".into(),
            po_id: "PO-BOOKS-101".into(),
            date: d_plan,
            part_id: PartId::new("BRKT-100"),
            lot_id: bomcad_erp_core::LotId::new("LOT-B1"),
            quantity: Decimal::from(5),
            unit_cost: Decimal::new(2450, 2),
            total_cost: Decimal::new(12250, 2),
            stock_event_id: "EVT-STK-1".into(),
            journal_entry_id: "JE-GR-B1".into(),
            goods_cost: Decimal::new(12250, 2),
            landed_cost_total: Decimal::ZERO,
            lines: vec![bomcad_books::purchasing::BooksGoodsReceiptLine {
                part_id: PartId::new("BRKT-100"),
                lot_id: bomcad_erp_core::LotId::new("LOT-B1"),
                unit: Unit::Ea,
                quantity: Decimal::from(5),
                goods_unit_cost: Decimal::new(2450, 2),
                allocated_landed_cost: Decimal::ZERO,
                effective_unit_cost: Decimal::new(2450, 2),
                total_cost: Decimal::new(12250, 2),
                stock_event_id: "EVT-STK-1".into(),
                journal_entry_id: "JE-GR-B1".into(),
            }],
            all_journal_entry_ids: vec!["JE-GR-B1".into()],
        };
        db.append(&[
            bomcad_erp_core::EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("MAIN")),
                "local-owner",
                "bomcad-books",
                "books_po",
                "PO-BOOKS-101",
                "books.po_created",
                serde_json::to_value(&books_po).unwrap(),
            ),
            bomcad_erp_core::EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("MAIN")),
                "local-owner",
                "bomcad-books",
                "books_receipt",
                "GR-BOOKS-101",
                "books.po_received",
                serde_json::to_value(&books_gr).unwrap(),
            ),
        ])
        .expect("append books PO + GR");

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("US-02"),
                    company: CompanyCode::new("US01"),
                    name: "Austin Overflow Plant".into(),
                    country_iso2: "US".into(),
                    calendar_code: "US".into(),
                    timezone: "America/Chicago".into(),
                    address: bomcad_master::PostalAddress::default(),
                },
            )?;
            let mut brkt_mrp = BTreeMap::new();
            brkt_mrp.insert(
                "US-01".to_string(),
                bomcad_master::PlantMrpSettings {
                    lead_time_days: 15,
                    preferred_vendor_id: Some(VendorId::new("V-ACME")),
                    ..Default::default()
                },
            );
            brkt_mrp.insert(
                "US-02".to_string(),
                bomcad_master::PlantMrpSettings {
                    lead_time_days: 10,
                    safety_stock: Decimal::from(2),
                    preferred_vendor_id: Some(VendorId::new("V-ACME")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("BRKT-100"),
                    company: CompanyCode::new("US01"),
                    sku: "BRKT-100".into(),
                    name: "CNC Mounting Bracket".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::new(2450, 2),
                    default_sell_price: Decimal::ZERO,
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
                    plant_mrp: brkt_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            MasterStore::create(
                tx,
                &bomcad_master::WorkCenterRecord {
                    id: "WC-CNC-01".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    code: "WC-CNC-01".into(),
                    name: "5-Axis CNC Mill".into(),
                    daily_capacity_minutes: 480,
                    labor_rate_per_hr: Decimal::from(75),
                    machine_overhead_rate_per_hr: Decimal::from(50),
                    setup_rate_per_hr: Some(Decimal::from(60)),
                    machine_count: 1,
                    shifts_per_day: 1,
                    alternate_wc_id: None,
                    equipment_ids: vec![],
                },
            )?;
            MasterStore::create(
                tx,
                &bomcad_master::SalesOrderRecord {
                    id: "SO-MULTI-1".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    customer_id: bomcad_erp_core::CustomerId::new("CUST-1"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_due),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: bomcad_master::SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("BRKT-100"),
                        description: "CNC Bracket".into(),
                        qty_ordered: Decimal::from(10),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(40),
                        requested_date: Some(d_due),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &PurchaseOrderRecord {
                    id: "PO-MSTR-1".into(),
                    company: CompanyCode::new("US01"),
                    plant_id: PlantId::new("US-01"),
                    vendor_id: VendorId::new("V-ACME"),
                    order_date: d_plan,
                    expected_date: Some(d_due),
                    currency: Currency::USD,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Received,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: PartId::new("BRKT-100"),
                        description: "CNC Mounting Bracket".into(),
                        unit_cost: Decimal::new(2450, 2),
                        unit: Unit::Ea,
                        qty_ordered: Decimal::from(2),
                        qty_received: Decimal::from(2),
                        require_mtr_cert: false,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: None,
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: None,
                    }],
                    landed_cost_charges: vec![],
                    required_date: None,
                    vendor_confirmed_date: None,
                    vendor_ack_status: None,
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed master");

        // Receive 12 unrestricted BRKT-100 at US-02 (safety stock 2 => 10 verified excess!)
        LedgerService::post_movement(
            db.as_ref(),
            &Actor::system_admin("local-owner"),
            &LedgerPolicy::new(Currency::USD),
            MovementRequest::goods_receipt_po(
                "US01",
                "US-02",
                "RAW1",
                "BRKT-100",
                Qty::each(12),
                Decimal::new(2450, 2),
                d_plan,
                "GR-US02-1",
            ),
        )
        .expect("post US-02 stock");

        // 1. Multi-plant APS shortage analyzer (no `plant` filter -> scope_all_plants=true, aps_enabled=true)
        let (st_sh, sh_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/hybrid-books-mfg/analyzers/shortage",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "planning_date": "2026-07-01"
            })),
        )
        .await;
        assert_eq!(st_sh, StatusCode::OK, "{sh_res}");
        assert_eq!(sh_res["data"]["scope_all_plants"], true);
        assert_eq!(sh_res["data"]["aps_enabled"], true);
        assert_eq!(sh_res["data"]["report"]["shortages_analyzed"], 1);
        let recs = sh_res["data"]["report"]["recommendations"].as_array().unwrap();
        assert!(
            recs.iter().any(|r| r["kind"] == "stock_transfer"),
            "expected verified US-02 -> US-01 stock transfer recommendation, got: {recs:?}"
        );

        // 2. PDF vendor invoice (base64 `%PDF-1.4`) matching live Books PO `PO-BOOKS-101`!
        let matched_pdf = build_minimal_pdf_bytes(&[
            "Acme Precision Supply",
            "Invoice #: INV-PDF-101",
            "Date: 2026-07-02",
            "PO #: PO-BOOKS-101",
            "Line 1: BRKT-100 Qty 5 @ $24.50 $122.50",
            "Subtotal: $122.50",
            "Total: $122.50",
        ]);
        let (st_pdf_ok, pdf_ok) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/hybrid-books-mfg/analyzers/invoice-match",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "filename": "acme-inv-101.pdf",
                "mime_type": "application/pdf",
                "content_base64": encode_base64_for_test(&matched_pdf),
                "stage_proposals": true
            })),
        )
        .await;
        assert_eq!(st_pdf_ok, StatusCode::OK, "{pdf_ok}");
        assert_eq!(pdf_ok["data"]["detected_format"], "pdf-invoice");
        assert_eq!(pdf_ok["data"]["matched_count"], 1, "{pdf_ok}");
        assert_eq!(pdf_ok["data"]["blocked_count"], 0);
        assert_eq!(pdf_ok["data"]["reports"][0]["po_id"], "PO-BOOKS-101");
        assert_eq!(pdf_ok["data"]["staged_proposals"][0]["kind"], "vendor_bill");

        // 3. Overbilled PDF invoice against Books PO `PO-BOOKS-101` -> BLOCKED on price variance!
        let overbilled_pdf = build_minimal_pdf_bytes(&[
            "Acme Precision Supply",
            "Invoice #: INV-PDF-102",
            "Date: 2026-07-02",
            "PO #: PO-BOOKS-101",
            "Total: $175.00",
        ]);
        let (st_pdf_blk, pdf_blk) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/hybrid-books-mfg/analyzers/invoice-match",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "filename": "acme-inv-102.pdf",
                "mime_type": "application/pdf",
                "content_base64": encode_base64_for_test(&overbilled_pdf),
                "stage_proposals": true
            })),
        )
        .await;
        assert_eq!(st_pdf_blk, StatusCode::OK, "{pdf_blk}");
        assert_eq!(pdf_blk["data"]["matched_count"], 0, "{pdf_blk}");
        assert_eq!(pdf_blk["data"]["blocked_count"], 1, "{pdf_blk}");
        assert_eq!(
            pdf_blk["data"]["staged_proposals"][0]["kind"],
            "invoice_three_way_block"
        );

        // 4. JSON invoice matching MasterStore PO `PO-MSTR-1`!
        let (st_json, json_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/hybrid-books-mfg/analyzers/invoice-match",
            &[("Authorization", &auth)],
            Some(&json!({
                "company": "US01",
                "po_id": "PO-MSTR-1",
                "invoice_json": {
                    "invoice_id": "INV-JSON-55",
                    "vendor_id": "V-ACME",
                    "date": "2026-07-02",
                    "currency": "USD",
                    "lines": [
                        { "po_line_no": 1, "part_id": "BRKT-100", "quantity": "2", "unit_price": "24.50" }
                    ]
                }
            })),
        )
        .await;
        assert_eq!(st_json, StatusCode::OK, "{json_res}");
        assert_eq!(json_res["data"]["detected_format"], "json-invoice");
        assert_eq!(json_res["data"]["matched_count"], 1, "{json_res}");
    }
}

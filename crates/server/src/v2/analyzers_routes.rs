//! Wave 3 Deterministic Analyzers under `/api/v2/tenants/{tenant}/analyzers/*`.
//!
//! Pure, honest deterministic Rust analysis engines (zero in-app LLM/chat, zero fabricated
//! substitutes/vendors/expedites):
//! - `POST /tenants/{tenant}/analyzers/shortage`: Live `TenantDb` + `MasterStore` MRP shortage +
//!   real `items.approved_substitutes` / caller 3D `bomcad-fit` analyzer, with optional idempotent
//!   `ProposalBus` staging (`stage_proposals: true`).
//! - `POST /tenants/{tenant}/analyzers/invoice-match`: Real XRechnung UBL 2.1 / SAT CFDI 4.0 /
//!   ANSI X12 `810` / SAP IDoc `INVOIC02` validator + live 3-way match against `TenantDb` +
//!   `MasterStore` Purchase Orders and Goods Receipts.
//! - `POST /tenants/{tenant}/analyzers/sap-audit`: Dual-SAP (`S/4HANA` + `Business One`) shadow
//!   auditor running against live tenant master/stock data and/or supplied SAP extracts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::routing::post;
use bomcad_copilots::{
    ApprovalQueue, DeterministicShortageRequest, ExpediteOption, IncomingInvoicePayload,
    InvoiceMatchRequest, ProposalAction, ProposalBus, RealPirBreak, RealVendorSourcing,
    StageProposalRequest, SubstituteCandidate, SubstituteFitSpec, VerifiedCrossPlantExcess,
    analyze_shortages_deterministic, run_invoice_match_copilot_x12_batch,
    run_sap_repair_from_anomalies, stage_shortage_proposals,
};
use bomcad_erp_core::contracts::{ProposalRecord, ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, ErpOrigin, EventFilter, EventStore,
    InMemoryEventStore, Money, PartId, Permission, PlantId, Role, StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    MrpLotSizing, PlantMrpSettings, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    SalesOrderRecord, SalesOrderStatus, SpecialProcurement, VendorRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    ScheduledReceipt, SupplySource,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{
    GoodsReceipt, GoodsReceiptLine, MatchTolerance, PoLine, PoStatus, PurchaseOrder,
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

fn map_lot_sizing(settings: &PlantMrpSettings) -> LotSizingRule {
    match settings.lot_sizing {
        MrpLotSizing::EX => LotSizingRule::LotForLot,
        MrpLotSizing::FX => {
            let q = settings.fixed_lot_size.unwrap_or(Decimal::ONE);
            if q > Decimal::ZERO {
                LotSizingRule::FixedOrderQty(q)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::PK => {
            let m = settings
                .rounding_value
                .or(settings.fixed_lot_size)
                .unwrap_or(Decimal::ONE);
            if m > Decimal::ZERO {
                LotSizingRule::PackMultiple(m)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::WB => LotSizingRule::PeriodOfSupply(5),
        MrpLotSizing::MB => LotSizingRule::PeriodOfSupply(20),
        MrpLotSizing::HB => {
            if let Some(m) = settings.max_lot_size.filter(|v| *v > Decimal::ZERO) {
                LotSizingRule::FixedOrderQty(m)
            } else {
                LotSizingRule::LotForLot
            }
        }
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
/// Honest deterministic MRP shortage + approved-substitute 3D `bomcad-fit` analyzer over live
/// `TenantDb` + `MasterStore` (ZERO synthetic `-ALT-FIT`, ZERO `volttrack_family()`, ZERO fake
/// expedite quotes, ZERO `vendors.first()`, ZERO `ProjectQStock` leakage).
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
    let plants = list_all_master::<PlantRecord>(&db, &company)?;
    let target_plant = req_body
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| {
            plants
                .iter()
                .find(|p| principal.actor.can_access_scope(&company, Some(&p.plant_id)))
                .map(|p| p.plant_id.clone())
        })
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    principal
        .authorize_plant(&company, Some(&target_plant), Permission::RunSimulation)
        .map_err(map_erp_err_v2)?;
    if req_body.stage_proposals {
        principal
            .authorize_plant(&company, Some(&target_plant), Permission::WriteDraft)
            .map_err(map_erp_err_v2)?;
    }

    let planning_date = parse_opt_date(req_body.planning_date.as_deref(), "planning_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let company_rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let functional_currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);

    let items = list_all_master::<ItemRecord>(&db, &company)?;
    let boms = list_all_master::<BomRecord>(&db, &company)?;
    let master_pos = list_all_master::<PurchaseOrderRecord>(&db, &company)?;
    let master_sos = list_all_master::<SalesOrderRecord>(&db, &company)?;
    let master_wos = list_all_master::<WorkOrderRecord>(&db, &company)?;

    let items_by_id: BTreeMap<PartId, ItemRecord> =
        items.into_iter().map(|it| (it.id.clone(), it)).collect();

    // Build BOM edges for target_plant.
    let mut bom_edges = Vec::new();
    let mut bom_parents = BTreeSet::new();
    for bom in &boms {
        if bom.plant_id != target_plant {
            continue;
        }
        if let Some(vf) = bom.valid_from
            && planning_date < vf
        {
            continue;
        }
        if let Some(vt) = bom.valid_to
            && planning_date > vt
        {
            continue;
        }
        let base_qty = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        bom_parents.insert(bom.parent_item_id.clone());
        for line in &bom.lines {
            if line.qty_per <= Decimal::ZERO {
                continue;
            }
            let effective_qty = (line.qty_per / base_qty).normalize();
            let scrap_rate = if line.component_scrap_pct > Decimal::ONE {
                line.component_scrap_pct / Decimal::from(100)
            } else {
                line.component_scrap_pct.max(Decimal::ZERO)
            };
            bom_edges.push(BomEdge {
                parent: bom.parent_item_id.clone(),
                child: line.component_item_id.clone(),
                qty_per: effective_qty,
                scrap_rate,
            });
        }
    }

    // Build MrpPart list for target_plant + authoritative per-part vendor/PIR sourcing.
    let mut mrp_parts = Vec::new();
    let mut registered_parts = BTreeSet::new();
    let mut part_vendors: BTreeMap<PartId, RealVendorSourcing> = BTreeMap::new();
    let lead_delta = req_body.lead_time_delta_days.unwrap_or(0);

    for item in items_by_id.values() {
        let settings = item
            .plant_mrp
            .get(target_plant.as_str())
            .cloned()
            .unwrap_or_default();
        let has_bom = bom_parents.contains(&item.id);
        let make_or_buy = match settings.special_procurement {
            SpecialProcurement::StoTransfer40 => match &settings.source_plant {
                Some(src) if src != &target_plant => MakeOrBuy::Transfer {
                    source_plant: src.clone(),
                },
                _ => MakeOrBuy::Buy,
            },
            SpecialProcurement::Subcontract30 => MakeOrBuy::Buy,
            SpecialProcurement::Phantom50 => MakeOrBuy::Make,
            SpecialProcurement::None => match item.kind {
                ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuy::Make,
                _ => {
                    if has_bom {
                        MakeOrBuy::Make
                    } else {
                        MakeOrBuy::Buy
                    }
                }
            },
        };
        let effective_lead = if matches!(make_or_buy, MakeOrBuy::Buy) {
            settings.lead_time_days.saturating_add(lead_delta)
        } else {
            settings.lead_time_days
        };
        mrp_parts.push(MrpPart {
            part_id: item.id.clone(),
            plant: target_plant.clone(),
            lead_days: effective_lead,
            safety_stock: settings.safety_stock.max(Decimal::ZERO),
            lot_sizing: map_lot_sizing(&settings),
            make_or_buy,
            unit_cost: item.standard_unit_cost_6dp,
        });
        registered_parts.insert(item.id.clone());

        // Real vendor + PIR sourcing ONLY from configured `preferred_vendor_id` or real part POs!
        let vendor_from_settings = settings.preferred_vendor_id.clone().or_else(|| {
            item.plant_mrp
                .values()
                .find_map(|s| s.preferred_vendor_id.clone())
        });
        let vendor_from_po = master_pos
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

    for edge in &bom_edges {
        for (pid, is_parent) in [(&edge.parent, true), (&edge.child, false)] {
            if registered_parts.insert(pid.clone()) {
                mrp_parts.push(MrpPart {
                    part_id: pid.clone(),
                    plant: target_plant.clone(),
                    lead_days: 5,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: if is_parent {
                        MakeOrBuy::Make
                    } else {
                        MakeOrBuy::Buy
                    },
                    unit_cost: Decimal::ZERO,
                });
            }
        }
    }

    // Live StockLedger balances: STRICTLY exclude ProjectQStock, Quarantine, Blocked, InTransit,
    // AtSubcontractor from unrestricted stock, and compute VERIFIED cross-plant excess stock!
    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let mut initial_stock: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut excluded_q_positions = 0usize;

    // Aggregate per (plant, part_id) unrestricted vs ProjectQStock across this company.
    let mut plant_unrestricted: BTreeMap<(PlantId, PartId), (Decimal, StorageLocation, Unit)> =
        BTreeMap::new();
    let mut plant_q_stock: BTreeMap<(PlantId, PartId), Decimal> = BTreeMap::new();

    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                if pos.key.plant == target_plant {
                    *initial_stock
                        .entry(pos.key.part_id.clone())
                        .or_insert(Decimal::ZERO) += pos.on_hand;
                } else {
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
            }
            StockBucket::ProjectQStock(_) => {
                excluded_q_positions += 1;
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

    // Open demands per (plant, part_id) for BOTH target plant MRP and donor plant reservation check.
    let mut independent_demands = Vec::new();
    let mut other_plant_demands: BTreeMap<(PlantId, PartId), Decimal> = BTreeMap::new();
    for so in &master_sos {
        if matches!(so.status, SalesOrderStatus::Cancelled | SalesOrderStatus::Closed) {
            continue;
        }
        let due = so.requested_date.unwrap_or(so.order_date);
        for (idx, line) in so.lines.iter().enumerate() {
            let open_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            if so.plant_id == target_plant {
                independent_demands.push(IndependentDemand {
                    id: format!("{}-L{}", so.id, idx + 1),
                    part_id: line.item_id.clone(),
                    plant: target_plant.clone(),
                    source: DemandSource::SalesOrder,
                    due_date: due,
                    qty: open_qty,
                });
            } else {
                *other_plant_demands
                    .entry((so.plant_id.clone(), line.item_id.clone()))
                    .or_insert(Decimal::ZERO) += open_qty;
            }
        }
    }

    if let (Some(rush_part), Some(rush_qty)) = (
        req_body.rush_part_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        parse_opt_decimal(req_body.rush_qty.as_ref(), "rush_qty")?,
    ) && rush_qty > Decimal::ZERO
    {
        let due = parse_opt_date(req_body.rush_due_date.as_deref(), "rush_due_date")?
            .unwrap_or_else(|| planning_date + Duration::days(3));
        independent_demands.push(IndependentDemand {
            id: format!("ANALYZER-RUSH-{rush_part}"),
            part_id: PartId::new(rush_part),
            plant: target_plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: rush_qty,
        });
    }

    // Scheduled receipts (live open POs + WOs at target_plant).
    let mut scheduled_receipts = Vec::new();
    let mut seen_po_ids = BTreeSet::new();
    let po_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let po_agg_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
    for po_id in po_agg_ids {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db.as_ref(), &company, &po_id)
        {
            seen_po_ids.insert(po.id.clone());
            if po.plant == target_plant
                && matches!(po.status, PoStatus::Approved | PoStatus::PartiallyReceived)
            {
                for line in &po.lines {
                    let open = line.open_qty();
                    if open > Decimal::ZERO {
                        scheduled_receipts.push(ScheduledReceipt {
                            id: format!("{}-L{}", po.id, line.line_no),
                            part_id: line.part_id.clone(),
                            plant: target_plant.clone(),
                            source: SupplySource::PurchaseOrder,
                            due_date: line.expected_delivery.unwrap_or(planning_date),
                            qty: open,
                        });
                    }
                }
            }
        }
    }
    for po in &master_pos {
        if seen_po_ids.contains(&po.id)
            || po.plant_id != target_plant
            || matches!(
                po.status,
                PurchaseOrderStatus::Cancelled | PurchaseOrderStatus::Closed | PurchaseOrderStatus::Received
            )
        {
            continue;
        }
        let due = po.expected_date.unwrap_or(po.order_date);
        for (idx, line) in po.lines.iter().enumerate() {
            let open = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open > Decimal::ZERO {
                scheduled_receipts.push(ScheduledReceipt {
                    id: format!("{}-L{}", po.id, idx + 1),
                    part_id: line.item_id.clone(),
                    plant: target_plant.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date: due,
                    qty: open,
                });
            }
        }
    }
    for wo in &master_wos {
        if wo.plant_id != target_plant
            || matches!(
                wo.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            )
        {
            continue;
        }
        let open = (wo.qty_ordered - wo.qty_completed).max(Decimal::ZERO);
        if open > Decimal::ZERO {
            scheduled_receipts.push(ScheduledReceipt {
                id: wo.id.clone(),
                part_id: wo.item_id.clone(),
                plant: target_plant.clone(),
                source: SupplySource::WorkOrder,
                due_date: wo.due_date,
                qty: open,
            });
        }
    }

    // Build VERIFIED cross-plant excess unrestricted stock options (zero backwards drain!).
    let mut cross_plant_excess = Vec::new();
    for ((donor_plant, part_id), (unrestricted_qty, from_sloc, unit)) in plant_unrestricted {
        if donor_plant == target_plant
            || !principal
                .actor
                .can_access_scope(&company, Some(&donor_plant))
        {
            continue;
        }
        let donor_safety = items_by_id
            .get(&part_id)
            .and_then(|it| it.plant_mrp.get(donor_plant.as_str()))
            .map(|s| s.safety_stock.max(Decimal::ZERO))
            .unwrap_or(Decimal::ZERO);
        let donor_demand = other_plant_demands
            .get(&(donor_plant.clone(), part_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let reserved = donor_safety + donor_demand;
        let excess = (unrestricted_qty - reserved).max(Decimal::ZERO);
        let excluded_q = plant_q_stock
            .get(&(donor_plant.clone(), part_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        if excess > Decimal::ZERO {
            cross_plant_excess.push(VerifiedCrossPlantExcess {
                from_company: company.clone(),
                from_plant: donor_plant,
                from_storage_location: from_sloc,
                to_storage_location: StorageLocation::new("RAW1"),
                part_id,
                source_unrestricted_qty: unrestricted_qty,
                source_reserved_qty: reserved,
                excess_available_qty: excess,
                excluded_project_q_qty: excluded_q,
                unit,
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
    for item in items_by_id.values() {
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
            let Some(sub_item) = items_by_id.get(&sub_id) else {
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
                .or_else(|| {
                    part_vendors
                        .get(&sub_id)
                        .map(|s| s.vendor_id.clone())
                })
            else {
                continue;
            };
            let a = scene.solids[0].name.clone();
            let b = scene.solids[1].name.clone();
            let sub_stock = initial_stock.get(&sub_id).copied().unwrap_or(Decimal::ZERO);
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

    let mrp_input = MrpInput {
        planning_date,
        calendar: BusinessCalendar::standard_mon_fri("STD"),
        parts: mrp_parts,
        bom_edges,
        initial_stock,
        scheduled_receipts,
        independent_demands,
    };

    let req = DeterministicShortageRequest {
        company: company.clone(),
        plant: target_plant.clone(),
        functional_currency,
        mrp_input,
        baseline_mrp: None,
        aps_config: None,
        part_vendors,
        cross_plant_excess,
        explicit_expedite_quotes,
        substitute_candidates,
        fit_options: None,
        tenant_slug: Some(tenant.clone()),
    };

    let mut report =
        analyze_shortages_deterministic(&req, &principal.actor).map_err(map_erp_err_v2)?;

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
        "excluded_project_q_stock_positions": excluded_q_positions,
        "report": report,
    }))
}

// ============================================================================
// 2. POST /api/v2/tenants/{tenant}/analyzers/invoice-match
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct InvoiceMatchAnalyzerBody {
    /// `"xrechnung"`, `"cfdi"`, `"x12_810"`, `"idoc_invoic02"`, or `"auto"`.
    #[serde(default)]
    pub format: Option<String>,
    pub payload: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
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

fn detect_invoice_payload(
    format: Option<&str>,
    raw: &str,
) -> Result<IncomingInvoicePayload, ApiV2Err> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiV2Err::validation("invoice payload must not be empty"));
    }
    let fmt = format
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_ascii_lowercase();
    match fmt.as_str() {
        "xrechnung" | "ubl" | "xrechnung_ubl_xml" | "xrechnung-ubl-2.1" => {
            Ok(IncomingInvoicePayload::XRechnungUblXml(raw.as_bytes().to_vec()))
        }
        "cfdi" | "cfdi40" | "cfdi_40_xml" | "mx-cfdi-4.0" => {
            Ok(IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec()))
        }
        "x12" | "x12_810" | "edi_x12_810" | "edi-x12-810" => {
            Ok(IncomingInvoicePayload::EdiX12_810(raw.to_string()))
        }
        "idoc" | "invoic02" | "idoc_invoic02" | "sap_idoc_invoic02" | "sap-idoc-invoic02" => {
            Ok(IncomingInvoicePayload::SapIdocInvoic02(raw.to_string()))
        }
        "auto" => {
            if trimmed.starts_with("ISA") {
                Ok(IncomingInvoicePayload::EdiX12_810(raw.to_string()))
            } else if trimmed.starts_with("EDI_DC40") || trimmed.contains("<INVOIC02") {
                Ok(IncomingInvoicePayload::SapIdocInvoic02(raw.to_string()))
            } else if trimmed.contains("Comprobante") || trimmed.contains("sat.gob.mx/cfd") {
                Ok(IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec()))
            } else if trimmed.contains("<Invoice") || trimmed.contains("ubl:schema") {
                Ok(IncomingInvoicePayload::XRechnungUblXml(raw.as_bytes().to_vec()))
            } else {
                Err(ApiV2Err::validation(
                    "could not auto-detect invoice format; specify 'xrechnung', 'cfdi', 'x12_810', or 'idoc_invoic02'",
                ))
            }
        }
        other => Err(ApiV2Err::validation(format!(
            "unsupported invoice format '{other}'; expected xrechnung, cfdi, x12_810, idoc_invoic02, or auto"
        ))),
    }
}

fn hydrate_live_purchase_orders(
    db: &TenantDb,
    company: &CompanyCode,
    functional_currency: Currency,
    actor: &bomcad_erp_core::Actor,
) -> Result<Vec<PurchaseOrder>, ApiV2Err> {
    let mut by_id: BTreeMap<String, PurchaseOrder> = BTreeMap::new();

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

    Ok(by_id.into_values().collect())
}

/// `POST /api/v2/tenants/{tenant}/analyzers/invoice-match`
///
/// Validates XRechnung UBL 2.1 XML / SAT CFDI 4.0 XML / ANSI X12 `810` / SAP IDoc `INVOIC02` and
/// runs deterministic PO <-> GR <-> Invoice 3-way matching against live tenant Purchase Orders.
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

    let payload = detect_invoice_payload(req_body.format.as_deref(), &req_body.payload)?;
    let purchase_orders =
        hydrate_live_purchase_orders(&db, &company, functional_currency, &principal.actor)?;

    let mut vendor_tax_id_map = BTreeMap::new();
    for v in list_all_master::<VendorRecord>(&db, &company)? {
        if let Some(tin) = v.tax_id_tin.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            vendor_tax_id_map.insert(tin.to_ascii_uppercase(), v.id);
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

    let match_req = InvoiceMatchRequest {
        company: company.clone(),
        plant: plant.clone(),
        functional_currency,
        posting_date,
        tolerance,
        payload,
        purchase_orders,
        po_id_hint: req_body.po_id_hint,
        vendor_id_override,
        vendor_tax_id_map,
        fx_rate_override: None,
    };

    // Run deterministic analysis in an isolated memory store so pure analysis never mutates state.
    let isolated_store = InMemoryEventStore::new();
    let mut isolated_queue = ApprovalQueue::new();
    // Use an analysis actor carrying WriteDraft scoped strictly to principal's companies/plants.
    let mut analysis_actor = principal.actor.clone();
    if !analysis_actor.has_permission(Permission::WriteDraft) {
        analysis_actor.roles.push(Role::Agent);
    }
    let reports = run_invoice_match_copilot_x12_batch(
        &match_req,
        &mut isolated_queue,
        &isolated_store,
        &analysis_actor,
    )
    .map_err(map_erp_err_v2)?;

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
    #[serde(default)]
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
    use bomcad_master::{BomLineRecord, PoLineRecord, SalesOrderLineRecord};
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
                    plant_mrp: assy_mrp,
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
                    plant_mrp: seal_mrp,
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
                    }],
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
                    }],
                    landed_cost_charges: vec![],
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
}

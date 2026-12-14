//! Live v2 Multi-Plant VoltTrack Enterprise Seeder (`TenantDb` + `MasterStore` + `StockLedger` + `EventStore`).
//!
//! Seeds the complete 3-company (`US01`, `DE01`, `MX01`), 3-plant (`US-01`, `DE-01`, `MX-01`)
//! VoltTrack Motion Systems digital twin **directly into a live SQLite WAL tenant vault**
//! (`<root>/tenants/<slug>/workspace.sqlite`) with **zero** frozen `state/erp_state.json` or
//! `state/phase2_state.json` files on disk.
//!
//! Every record is written through canonical live v2 APIs:
//! - [`TenantRegistry`] / [`TenantDb`] (SQLite WAL vault, CQRS materialized projections, `health_stats()`)
//! - [`MasterStore`] (`enterprise_mfg` COA template for all 3 legal entities, companies, plants,
//!   work centers, routings, multi-level BOMs, multi-plant SAP MRP 1–4 items with PIR price breaks,
//!   vendors, customers, open POs, open SOs, and released WOs)
//! - [`LedgerService`] / [`StockLedger`] (real `101` goods receipts per company currency with strict
//!   plant isolation and `ProjectQStock` separation — `0.00` GL reconciliation variance)
//! - [`PurchaseOrder`], [`SalesOrder`], [`OpsEngine`], [`SourcingCatalog`], [`SalesMasterCatalog`],
//!   and [`MaintenanceRegistry`] (live event-sourced operational aggregates + active persistent
//!   `pm.breakdown_reported` work-center outage).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use bomcad_erp_core::{
    AccountCode, Actor, BusinessCalendar, Checkpoint, CompanyCode, CostCenter, Currency,
    CustomerId, ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FxTable, Money,
    PartId, PartyTaxInfo, PlantId, Qty, Revision, Role, StorageLocation, Unit, VendorId, WbsId,
    accounts,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_maintenance::{
    Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId, MaintenanceOrderId,
    MaintenanceRegistry, ReportBreakdownInput, SparePartReservation,
};
use bomcad_master::{
    BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord, ItemKind, ItemRecord,
    ListQuery, MasterEntity, MasterStore, MrpLotSizing, MrpType as MasterMrpType, PirBreak,
    PlanningStrategy as MasterPlanningStrategy, PlantMrpSettings, PlantRecord, PoLineRecord,
    PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus, RoutingOpRecord, RoutingRecord,
    SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus as MasterSalesOrderStatus,
    SpecialProcurement, VendorRecord, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::{
    ApsConfig, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuyV2, MrpInput, MrpPartV2,
    MrpType, MrpV2Input, PlanningSegment, PlanningStrategy, PlantBomEdge, PlantPartKey,
    PmBreakdownOutage, ScheduledReceipt, SupplySource, hydrate_scenario_from_store,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::{TenantDb, TenantHealthStats, TenantRegistry};
use bomcad_procure::{
    PoLine, PoStatus, PriceBreak, PurchaseOrder, PurchasingInfoRecord, SourcingCatalog, Vendor,
};
use bomcad_sales::{
    CustomerMaster, CustomerTier, DiscountRule, PriceList, PriceListEntry, SalesMasterCatalog,
    SalesOrder, SalesOrderLine, SalesOrderStatus as CoreSalesOrderStatus, VolumeTier,
};
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;

const V2_SEED_WRITER: &str = "volttrack-v2-seeder";

/// Canonical breakdown order ID persisted via `pm.breakdown_reported` on `WC-US-FAB`.
pub const VOLTTRACK_V2_BREAKDOWN_ORDER_ID: &str = "MO-BRK-US01-001";

/// Configuration for [`seed_volttrack_v2_tenant`].
#[derive(Debug, Clone)]
pub struct VoltTrackV2SeedConfig {
    /// Registry root directory under which `<root>/tenants/<slug>/workspace.sqlite` is created.
    pub root_dir: PathBuf,
    /// Strict lowercase tenant slug matching `[a-z0-9_-]{1,64}` (defaults to `"volttrack"`).
    pub tenant_slug: String,
    /// Operational anchor date for opening `101` GRs, open POs/SOs/WOs, and active PM breakdown outage.
    /// Defaults to `Utc::now().date_naive()`.
    pub as_of: NaiveDate,
}

impl VoltTrackV2SeedConfig {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
            tenant_slug: "volttrack".to_string(),
            as_of: Utc::now().date_naive(),
        }
    }

    pub fn with_tenant_slug(mut self, slug: impl Into<String>) -> Self {
        self.tenant_slug = slug.into();
        self
    }

    pub fn with_as_of(mut self, as_of: NaiveDate) -> Self {
        self.as_of = as_of;
        self
    }
}

/// Per-plant live stock totals strictly separated by bucket (`Unrestricted` vs `ProjectQStock`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantStockBucketTotals {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub currency: Currency,
    pub unrestricted_positions: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrestricted_qty_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrestricted_value_total: Decimal,
    pub q_stock_positions: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub q_stock_qty_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub q_stock_value_total: Decimal,
    pub gl_reconciled: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_variance: Decimal,
}

/// Entity counts persisted into `MasterStore` and live `TenantDb` event streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoltTrackV2EntityCounts {
    pub companies: usize,
    pub plants: usize,
    pub coa_accounts: usize,
    pub work_centers: usize,
    pub routings: usize,
    pub boms: usize,
    pub parts: usize,
    pub vendors: usize,
    pub customers: usize,
    pub pirs: usize,
    pub stock_receipts: usize,
    pub open_purchase_orders: usize,
    pub open_sales_orders: usize,
    pub open_work_orders: usize,
    pub pm_equipment: usize,
    pub active_pm_outages: usize,
}

/// Structured summary returned by [`seed_volttrack_v2_tenant`] and [`seed_volttrack_v2_into_db`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoltTrackV2SeedSummary {
    pub tenant_slug: String,
    pub business_profile: String,
    pub as_of: NaiveDate,
    pub db_path: Option<PathBuf>,
    pub counts: VoltTrackV2EntityCounts,
    /// Per-plant live stock totals keyed by plant ID (`"US-01"`, `"DE-01"`, `"MX-01"`).
    pub stock_by_plant: BTreeMap<String, PlantStockBucketTotals>,
    /// Verified O(1) `TenantDb::health_stats()` snapshot read from the live WAL vault.
    pub health_stats: TenantHealthStats,
    /// Active persistent PM breakdown order ID emitted via `pm.breakdown_reported`.
    pub active_breakdown_order_id: String,
    /// Verified `true` when zero frozen `erp_state.json` / `phase2_state.json` files exist on disk.
    pub zero_frozen_erp_state_json: bool,
}

/// Complete live-hydrated multi-plant MRP II + APS state read directly from `TenantDb` + `MasterStore`.
#[derive(Debug, Clone)]
pub struct VoltTrackV2HydratedMrp {
    pub mrp_v2: MrpV2Input,
    pub aps_config: ApsConfig,
    pub pm_outages: Vec<PmBreakdownOutage>,
    pub excluded_q_stock_positions: usize,
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn seeder_actor() -> Actor {
    Actor {
        id: "volttrack-v2-controller".into(),
        display_name: "VoltTrack Global Operations Controller".into(),
        roles: vec![
            Role::Admin,
            Role::Accountant,
            Role::Buyer,
            Role::Engineer,
            Role::Planner,
            Role::SalesRep,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
        ],
        allowed_companies: vec![
            CompanyCode::from("US01"),
            CompanyCode::from("DE01"),
            CompanyCode::from("MX01"),
        ],
        allowed_plants: vec![
            PlantId::from("US-01"),
            PlantId::from("DE-01"),
            PlantId::from("MX-01"),
        ],
    }
}

/// Thin `EventStore` adapter over `&TenantDb` ensuring historical `as_of` seed runs never stamp
/// event `occurred_at` dates after `as_of` (while delegating 100% of writes & OCC checks directly
/// to `TenantDb`).
struct AsOfStampedStore<'a> {
    inner: &'a TenantDb,
    as_of: NaiveDate,
}

impl<'a> AsOfStampedStore<'a> {
    fn clamp_events(&self, events: &[EventEnvelope]) -> Vec<EventEnvelope> {
        let cap_ts = Utc
            .from_utc_datetime(
                &self
                    .as_of
                    .and_hms_opt(12, 0, 0)
                    .expect("valid midday timestamp"),
            );
        events
            .iter()
            .cloned()
            .map(|mut ev| {
                if ev.occurred_at.date_naive() > self.as_of {
                    ev.occurred_at = cap_ts;
                }
                ev
            })
            .collect()
    }
}

impl EventStore for AsOfStampedStore<'_> {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let clamped = self.clamp_events(events);
        self.inner.append(&clamped)
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let clamped = self.clamp_events(events);
        self.inner
            .append_expected(aggregate_type, aggregate_id, expected_version, &clamped)
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let clamped = self.clamp_events(events);
        self.inner.append_expected_all(expected, &clamped)
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        self.inner.query(filter)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.inner.get(id)
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.inner.latest_seq()
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.inner.save_checkpoint(cp)
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.inner.latest_checkpoint(company)
    }
}

/// Creates a brand-new isolated VoltTrack v2 tenant vault at `<root>/tenants/<slug>/workspace.sqlite`
/// (SQLite WAL mode) and seeds the complete 3-company (`US01`, `DE01`, `MX01`), 3-plant
/// (`US-01`, `DE-01`, `MX-01`) enterprise directly through live `TenantDb`, `MasterStore`,
/// `StockLedger`, and `EventStore` APIs.
///
/// Never creates or depends on frozen `state/erp_state.json` or `state/phase2_state.json` files.
pub fn seed_volttrack_v2_tenant(cfg: &VoltTrackV2SeedConfig) -> Result<VoltTrackV2SeedSummary> {
    let registry = TenantRegistry::open(&cfg.root_dir)
        .with_context(|| format!("open TenantRegistry at {}", cfg.root_dir.display()))?;
    let db = registry
        .create_tenant(&cfg.tenant_slug, Some(BusinessProfile::EnterpriseMfg.as_str()))
        .with_context(|| format!("create isolated TenantDb vault '{}'", cfg.tenant_slug))?;

    let mut summary = seed_volttrack_v2_into_db(db.as_ref(), &cfg.tenant_slug, cfg.as_of)?;
    summary.zero_frozen_erp_state_json = !contains_frozen_state_json(&cfg.root_dir)?;
    ensure!(
        summary.zero_frozen_erp_state_json,
        "v2 tenant seeder must never create frozen erp_state.json or phase2_state.json files"
    );
    Ok(summary)
}

/// Seeds the complete 3-company, 3-plant VoltTrack v2 enterprise directly into an existing
/// [`TenantDb`] handle (file-backed WAL or in-memory).
pub fn seed_volttrack_v2_into_db(
    db: &TenantDb,
    tenant_slug: &str,
    as_of: NaiveDate,
) -> Result<VoltTrackV2SeedSummary> {
    let actor = seeder_actor();
    let store = AsOfStampedStore { inner: db, as_of };
    let profile = BusinessProfile::EnterpriseMfg;

    db.set_tenant_metadata(Some(tenant_slug), Some(profile.as_str()))
        .context("set TenantDb tenant_slug and business_profile metadata")?;
    db.with_writer_tx(|tx| MasterStore::init_schema(tx))
        .context("initialize MasterStore schema tables")?;

    // 1. Companies, Plants, and `enterprise_mfg` COA template for US01, DE01, MX01.
    let companies = build_master_companies();
    let plants = build_master_plants();
    let work_centers = build_master_work_centers();
    let routings = build_master_routings();
    let vendors = build_master_vendors();
    let customers = build_master_customers();
    let items = build_master_items();
    let boms = build_master_boms(as_of);

    let mut coa_accounts_total = 0usize;
    db.with_writer_tx(|tx| {
        for co in &companies {
            MasterStore::create(tx, co)?;
            let accts = MasterStore::seed_coa_for_profile(tx, co.company_code.as_str(), profile)?;
            coa_accounts_total += accts.len();
        }
        for pl in &plants {
            MasterStore::create(tx, pl)?;
        }
        for wc in &work_centers {
            MasterStore::create(tx, wc)?;
        }
        for rt in &routings {
            MasterStore::create(tx, rt)?;
        }
        for v in &vendors {
            MasterStore::create(tx, v)?;
        }
        for c in &customers {
            MasterStore::create(tx, c)?;
        }
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        Ok(())
    })
    .context("persist VoltTrack v2 master records and enterprise_mfg COA into MasterStore")?;

    // Emit canonical `company.created` events into `TenantDb` so `proj_companies` + `known_companies()`
    // stay 100% synchronized in O(1).
    let company_events: Vec<EventEnvelope> = companies
        .iter()
        .map(|co| {
            let erp_origin = if co.company_code.as_str() == "MX01" {
                "sap_b1"
            } else {
                "sap_s4_hana"
            };
            EventEnvelope::new(
                co.company_code.clone(),
                None,
                &actor.id,
                V2_SEED_WRITER,
                "company",
                co.company_code.as_str(),
                "company.created",
                json!({
                    "company_code": co.company_code.as_str(),
                    "legal_name": co.legal_name,
                    "functional_currency": co.base_currency.as_str(),
                    "business_profile": profile.as_str(),
                    "profile": profile.as_str(),
                    "erp_origin": erp_origin,
                    "tax_id": co.tax_id,
                    "country_iso2": co.country_iso2,
                    "tenant_slug": tenant_slug,
                }),
            )
        })
        .collect();
    store
        .append(&company_events)
        .context("append company.created events to TenantDb")?;

    // 2. Event-sourced SourcingCatalog (Vendors + PIRs) and SalesMasterCatalog (Customers + PriceLists).
    let pirs_count = seed_sourcing_catalog_events(&store, &actor, as_of)?;
    seed_sales_catalog_events(&store, &actor, as_of)?;

    // 3. Live plant-isolated Unrestricted stock AND ProjectQStock via real `101` GRs into `TenantDb`.
    let fx_table = build_seed_fx_table(as_of)?;
    let ledger_policy = build_v2_ledger_policy(&fx_table);
    let stock_receipts = seed_opening_stock_101(&store, &actor, &ledger_policy, as_of)?;

    // 4. Live open Purchase Orders (EventStore `po.*` + MasterStore `PurchaseOrderRecord`).
    let open_purchase_orders = seed_open_purchase_orders(db, &store, &actor, as_of)?;

    // 5. Live open Sales Orders (EventStore `so.*` + MasterStore `SalesOrderRecord`).
    let open_sales_orders = seed_open_sales_orders(db, &store, &actor, as_of)?;

    // 6. Live open Released Work Orders (EventStore `wo.*` + MasterStore `WorkOrderRecord`).
    let open_work_orders = seed_open_work_orders(db, &store, &actor, as_of)?;

    // 7. Live PM Equipment + active persistent `pm.breakdown_reported` work-center outage.
    let (pm_equipment, active_breakdown_order_id) = seed_pm_and_breakdown(&store, &actor, as_of)?;

    // 8. Verify live StockLedger reconciliation (`0.00` variance) and strict plant/bucket totals.
    let stock_by_plant = compute_and_verify_stock_by_plant(db)?;

    // 9. Verify active persistent PM outages in `TenantDb` CQRS projection.
    let active_us_outages = db
        .query_pm_outages(&CompanyCode::new("US01"), Some("US-01"), true)
        .context("query proj_pm_outages for US-01")?;
    ensure!(
        active_us_outages
            .iter()
            .any(|o| o.outage_id == active_breakdown_order_id && o.active),
        "expected active pm.breakdown_reported outage '{active_breakdown_order_id}' in proj_pm_outages"
    );

    // 10. Verify O(1) `TenantDb::health_stats()`.
    let health_stats = db.health_stats().context("read TenantDb::health_stats")?;
    ensure!(
        health_stats.event_count > 0 && health_stats.event_count == health_stats.last_seq,
        "TenantDb health_stats event_count ({}) must match last_seq ({})",
        health_stats.event_count,
        health_stats.last_seq
    );
    ensure!(
        health_stats.companies
            == vec![
                CompanyCode::new("DE01"),
                CompanyCode::new("MX01"),
                CompanyCode::new("US01"),
            ],
        "expected all 3 VoltTrack companies in health_stats, got {:?}",
        health_stats.companies
    );

    let zero_frozen_erp_state_json = match db.path() {
        Some(p) => match p.parent() {
            Some(dir) => !contains_frozen_state_json(dir)?,
            None => true,
        },
        None => true,
    };

    Ok(VoltTrackV2SeedSummary {
        tenant_slug: tenant_slug.to_string(),
        business_profile: profile.as_str().to_string(),
        as_of,
        db_path: db.path().map(Path::to_path_buf),
        counts: VoltTrackV2EntityCounts {
            companies: companies.len(),
            plants: plants.len(),
            coa_accounts: coa_accounts_total,
            work_centers: work_centers.len(),
            routings: routings.len(),
            boms: boms.len(),
            parts: items.len(),
            vendors: vendors.len(),
            customers: customers.len(),
            pirs: pirs_count,
            stock_receipts,
            open_purchase_orders,
            open_sales_orders,
            open_work_orders,
            pm_equipment,
            active_pm_outages: active_us_outages.len(),
        },
        stock_by_plant,
        health_stats,
        active_breakdown_order_id,
        zero_frozen_erp_state_json,
    })
}

/// Hydrates a complete multi-plant [`MrpV2Input`] and [`ApsConfig`] directly from live
/// [`TenantDb`] (`StockLedger`, `po.*`, `so.*`, `pm.*`) and [`MasterStore`] (`ItemRecord`,
/// `BomRecord`, `WorkCenterRecord`, `RoutingRecord`, `WorkOrderRecord`) with zero frozen JSON files.
pub fn hydrate_volttrack_v2_mrp(
    db: &TenantDb,
    planning_date: NaiveDate,
) -> Result<VoltTrackV2HydratedMrp> {
    let calendar = BusinessCalendar::standard_mon_fri("VOLTTRACK-GLOBAL");
    let items = list_all_master_tenant::<ItemRecord>(db)?;
    let boms = list_all_master_tenant::<BomRecord>(db)?;
    let master_wos = list_all_master_tenant::<WorkOrderRecord>(db)?;
    let master_wcs = list_all_master_tenant::<WorkCenterRecord>(db)?;
    let master_routings = list_all_master_tenant::<RoutingRecord>(db)?;
    let master_companies = list_all_master_tenant::<CompanyRecord>(db)?;
    let currency_by_company: BTreeMap<String, Currency> = master_companies
        .into_iter()
        .map(|c| (c.company_code.as_str().to_string(), c.base_currency))
        .collect();

    let mut mrp_v2 = MrpV2Input::new(planning_date, calendar.clone());
    mrp_v2.isolate_wbs_segments = true;

    // 1. Multi-plant BOM edges from MasterStore.
    let mut bom_parents_by_plant: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for bom in &boms {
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
        bom_parents_by_plant.insert((bom.parent_item_id.clone(), bom.plant_id.clone()));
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
            mrp_v2.plant_bom_edges.push(PlantBomEdge {
                plant: bom.plant_id.clone(),
                parent: bom.parent_item_id.clone(),
                child: line.component_item_id.clone(),
                qty_per: effective_qty,
                scrap_rate,
            });
        }
    }

    // 2. Multi-plant SAP MRP 1-4 ItemRecords -> MrpPartV2.
    let mut registered_part_plants: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    let mut items_by_id: BTreeMap<PartId, ItemRecord> = BTreeMap::new();
    for item in items {
        for (plant_str, settings) in &item.plant_mrp {
            let plant = PlantId::new(plant_str);
            let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
            mrp_v2
                .parts
                .push(build_mrp_part_v2(&item, &plant, settings, has_bom));
            registered_part_plants.insert((item.id.clone(), plant));
        }
        items_by_id.insert(item.id.clone(), item);
    }

    for edge in &mrp_v2.plant_bom_edges {
        for (pid, is_parent) in [(&edge.parent, true), (&edge.child, false)] {
            if registered_part_plants.insert((pid.clone(), edge.plant.clone())) {
                if let Some(item) = items_by_id.get(pid) {
                    let settings = item
                        .plant_mrp
                        .get(edge.plant.as_str())
                        .cloned()
                        .unwrap_or_default();
                    mrp_v2.parts.push(build_mrp_part_v2(
                        item,
                        &edge.plant,
                        &settings,
                        is_parent,
                    ));
                } else {
                    mrp_v2.parts.push(MrpPartV2::new(
                        pid.clone(),
                        edge.plant.clone(),
                        if is_parent {
                            MakeOrBuyV2::Make
                        } else {
                            MakeOrBuyV2::Buy
                        },
                        5,
                        Decimal::ZERO,
                    ));
                }
            }
        }
    }

    // 3. Live StockLedger balances across ALL companies — strictly isolating Unrestricted per plant
    //    and keeping `ProjectQStock` strictly in `segment_initial_stock` (NEVER unrestricted!).
    let mut excluded_q_stock_positions = 0usize;
    for company in db.known_companies()? {
        let ledger = StockLedger::project(db, &company)?;
        for pos in ledger.positions() {
            if pos.on_hand <= Decimal::ZERO {
                continue;
            }
            match &pos.key.bucket {
                StockBucket::Unrestricted => {
                    *mrp_v2
                        .plant_initial_stock
                        .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
                        .or_insert(Decimal::ZERO) += pos.on_hand;
                }
                StockBucket::ProjectQStock(wbs) => {
                    excluded_q_stock_positions += 1;
                    let seg_key = PlantPartKey::project_wbs(
                        pos.key.part_id.clone(),
                        pos.key.plant.clone(),
                        wbs.as_str(),
                    );
                    *mrp_v2
                        .segment_initial_stock
                        .entry(seg_key)
                        .or_insert(Decimal::ZERO) += pos.on_hand;
                }
                StockBucket::Quarantine
                | StockBucket::InTransit
                | StockBucket::Blocked
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns => {}
            }
        }
    }

    // 4. Live open Purchase Orders replayed directly from EventStore (`po.*`).
    let po_events = db.query(&EventFilter {
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    let mut po_keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
    for ev in &po_events {
        po_keys.insert((ev.company.clone(), ev.aggregate_id.clone()));
    }
    for (company, po_id) in po_keys {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, &company, &po_id)
            && matches!(po.status, PoStatus::Approved | PoStatus::PartiallyReceived)
        {
            for line in &po.lines {
                let open_qty = line.open_qty();
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                let rcpt_id = format!("{}-L{}", po.id, line.line_no);
                if let Some(ref wbs) = line.wbs_id {
                    mrp_v2.receipt_segments.insert(
                        rcpt_id.clone(),
                        PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
                    );
                }
                mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                    id: rcpt_id,
                    part_id: line.part_id.clone(),
                    plant: po.plant.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date: line.expected_delivery.unwrap_or(planning_date),
                    qty: open_qty,
                });
            }
        }
    }

    // 5. Live open Work Orders from MasterStore.
    for wo in &master_wos {
        if !matches!(
            wo.status,
            MasterWorkOrderStatus::Planned
                | MasterWorkOrderStatus::Released
                | MasterWorkOrderStatus::InProgress
        ) {
            continue;
        }
        let open_qty = wo.qty_ordered - wo.qty_completed - wo.qty_scrapped + wo.qty_remake;
        if open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref wbs) = wo.wbs_id {
            mrp_v2.receipt_segments.insert(
                wo.id.clone(),
                PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
            );
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.clone(),
            part_id: wo.item_id.clone(),
            plant: wo.plant_id.clone(),
            source: SupplySource::WorkOrder,
            due_date: wo.due_date,
            qty: open_qty,
        });
    }

    // 6. Live open Sales Orders replayed directly from EventStore (`so.*`).
    let so_events = db.query(&EventFilter {
        aggregate_type: Some("so".to_string()),
        ..Default::default()
    })?;
    let mut so_keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
    for ev in &so_events {
        so_keys.insert((ev.company.clone(), ev.aggregate_id.clone()));
    }
    for (company, so_id) in so_keys {
        if let Ok(so) = SalesOrder::replay_from_store_for_company(db, &company, &so_id)
            && matches!(
                so.status,
                CoreSalesOrderStatus::Created
                    | CoreSalesOrderStatus::Allocated
                    | CoreSalesOrderStatus::PartiallyShipped
            )
        {
            for line in &so.lines {
                let open_qty = line.open_to_ship();
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                mrp_v2.independent_demands.push(IndependentDemand {
                    id: format!("{}-L{}", so.id, line.line_no),
                    part_id: line.part_id.clone(),
                    plant: so.plant.clone(),
                    source: match &line.wbs_id {
                        Some(wbs) => DemandSource::Wbs(wbs.clone()),
                        None => DemandSource::SalesOrder,
                    },
                    due_date: line.promised_date.unwrap_or(so.requested_delivery_date),
                    qty: open_qty,
                });
            }
        }
    }

    // 7. Live persistent `pm.breakdown_reported` outages hydrated via `hydrate_scenario_from_store`.
    let probe = MrpInput {
        planning_date,
        calendar: calendar.clone(),
        parts: Vec::new(),
        bom_edges: Vec::new(),
        initial_stock: BTreeMap::new(),
        scheduled_receipts: Vec::new(),
        independent_demands: Vec::new(),
    };
    let pm_outages = hydrate_scenario_from_store(&probe, None, db, planning_date)?
        .hydrated_pm_outages;

    // 8. Finite-capacity APS configuration from live WorkCenterRecords + RoutingRecords + PM outages.
    let work_centers: Vec<WorkCenter> = master_wcs
        .into_iter()
        .map(|wc| {
            let ccy = currency_by_company
                .get(wc.company.as_str())
                .copied()
                .unwrap_or(Currency::USD);
            let kind = if wc.id.contains("TEST") {
                WorkCenterKind::TestBench
            } else if wc.id.contains("HARN") {
                WorkCenterKind::Wiring
            } else if wc.id.contains("ASM") {
                WorkCenterKind::Assembly
            } else {
                WorkCenterKind::Cnc
            };
            WorkCenter {
                id: WorkCenterId::new(wc.id),
                plant: wc.plant_id,
                name: wc.name,
                kind,
                daily_capacity_minutes: wc.daily_capacity_minutes.max(1),
                labor_rate_per_hr: wc.labor_rate_per_hr,
                machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
                currency: ccy,
                cost_center: None,
                calendar: calendar.clone(),
            }
        })
        .collect();

    let mut routings_map: BTreeMap<PartId, Routing> = BTreeMap::new();
    for rt in master_routings {
        if rt.ops.is_empty() {
            continue;
        }
        let ops = rt
            .ops
            .into_iter()
            .map(|op| RoutingOperation {
                seq: op.op_seq,
                work_center_id: WorkCenterId::new(op.work_center_id),
                description: op.name,
                setup_minutes: op.setup_minutes,
                run_minutes_per_unit: op.run_minutes_per_unit,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            })
            .collect();
        routings_map.insert(
            rt.item_id.clone(),
            Routing {
                id: RoutingId::new(rt.id),
                part_id: rt.item_id,
                revision: rt.revision,
                plant: rt.plant_id,
                operations: ops,
            },
        );
    }

    let aps_config =
        ApsConfig::new(work_centers, routings_map, Vec::new()).with_pm_outages(pm_outages.clone());

    Ok(VoltTrackV2HydratedMrp {
        mrp_v2,
        aps_config,
        pm_outages,
        excluded_q_stock_positions,
    })
}

// ============================================================================
// Internal Builders — MasterStore Entities
// ============================================================================

fn build_master_companies() -> Vec<CompanyRecord> {
    vec![
        CompanyRecord {
            company_code: CompanyCode::new("US01"),
            legal_name: "VoltTrack Motion Systems Inc.".into(),
            business_profile: BusinessProfile::EnterpriseMfg,
            base_currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: "47-4829104".into(),
            street: "1200 Industrial Pkwy".into(),
            city: "Omaha".into(),
            state: "NE".into(),
            postal_code: "68102".into(),
            country_iso2: "US".into(),
            phone: Some("+1-402-555-0101".into()),
            email: Some("finance@volttrack-us.example".into()),
            website: Some("https://volttrack.example".into()),
            remit_to_note: Some("ACH / Wire to VoltTrack US01 Omaha Treasury".into()),
            logo_base64: None,
            show_barcode: true,
            multi_entity_group_id: Some("VOLTTRACK-GLOBAL".into()),
        },
        CompanyRecord {
            company_code: CompanyCode::new("DE01"),
            legal_name: "VoltTrack Motion Systems GmbH".into(),
            business_profile: BusinessProfile::EnterpriseMfg,
            base_currency: Currency::EUR,
            fiscal_year_start_month: 1,
            tax_id: "DE812345678".into(),
            street: "Industriestrasse 18".into(),
            city: "Weil am Rhein".into(),
            state: "BW".into(),
            postal_code: "79576".into(),
            country_iso2: "DE".into(),
            phone: Some("+49-7621-555010".into()),
            email: Some("buchhaltung@volttrack-de.example".into()),
            website: Some("https://volttrack.example/de".into()),
            remit_to_note: Some("SEPA IBAN VoltTrack DE01 Weil am Rhein".into()),
            logo_base64: None,
            show_barcode: true,
            multi_entity_group_id: Some("VOLTTRACK-GLOBAL".into()),
        },
        CompanyRecord {
            company_code: CompanyCode::new("MX01"),
            legal_name: "VoltTrack Motion Systems de Mexico S.A. de C.V.".into(),
            business_profile: BusinessProfile::EnterpriseMfg,
            base_currency: Currency::MXN,
            fiscal_year_start_month: 1,
            tax_id: "VTM200101AB1".into(),
            street: "Av. Parque Industrial 450".into(),
            city: "Monterrey".into(),
            state: "NL".into(),
            postal_code: "64000".into(),
            country_iso2: "MX".into(),
            phone: Some("+52-81-5550-1000".into()),
            email: Some("finanzas@volttrack-mx.example".into()),
            website: Some("https://volttrack.example/mx".into()),
            remit_to_note: Some("SPEI CLABE VoltTrack MX01 Monterrey".into()),
            logo_base64: None,
            show_barcode: true,
            multi_entity_group_id: Some("VOLTTRACK-GLOBAL".into()),
        },
    ]
}

fn build_master_plants() -> Vec<PlantRecord> {
    vec![
        PlantRecord {
            plant_id: PlantId::new("US-01"),
            company: CompanyCode::new("US01"),
            name: "Omaha Heavy Reel & ETO Crane Plant".into(),
            address: PostalAddress {
                street: "1200 Industrial Pkwy".into(),
                street2: None,
                city: "Omaha".into(),
                state: "NE".into(),
                postal_code: "68102".into(),
                country_iso2: "US".into(),
            },
            country_iso2: "US".into(),
            timezone: "America/Chicago".into(),
            calendar_code: "US-01".into(),
        },
        PlantRecord {
            plant_id: PlantId::new("DE-01"),
            company: CompanyCode::new("DE01"),
            name: "Weil am Rhein Master Engineering & Rail/Slip-Ring HQ".into(),
            address: PostalAddress {
                street: "Industriestrasse 18".into(),
                street2: None,
                city: "Weil am Rhein".into(),
                state: "BW".into(),
                postal_code: "79576".into(),
                country_iso2: "DE".into(),
            },
            country_iso2: "DE".into(),
            timezone: "Europe/Berlin".into(),
            calendar_code: "DE-01".into(),
        },
        PlantRecord {
            plant_id: PlantId::new("MX-01"),
            company: CompanyCode::new("MX01"),
            name: "Monterrey Festoon & Harness Assembly Subsidiary".into(),
            address: PostalAddress {
                street: "Av. Parque Industrial 450".into(),
                street2: None,
                city: "Monterrey".into(),
                state: "NL".into(),
                postal_code: "64000".into(),
                country_iso2: "MX".into(),
            },
            country_iso2: "MX".into(),
            timezone: "America/Monterrey".into(),
            calendar_code: "MX-01".into(),
        },
    ]
}

fn build_master_work_centers() -> Vec<WorkCenterRecord> {
    vec![
        WorkCenterRecord {
            id: "WC-US-FAB".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            code: "WC-US-FAB".into(),
            name: "Omaha Drum & Bracket Weld Cell".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("78.00"),
            machine_overhead_rate_per_hr: dec("45.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-CNC-US01".into()],
        },
        WorkCenterRecord {
            id: "WC-US-ASM".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            code: "WC-US-ASM".into(),
            name: "Omaha Heavy Motorized Reel Assembly".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("72.00"),
            machine_overhead_rate_per_hr: dec("30.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-PRINT-H2C-01".into()],
        },
        WorkCenterRecord {
            id: "WC-US-TEST".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            code: "WC-US-TEST".into(),
            name: "Omaha ATEX Hi-Pot & Torque Test Bench".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("85.00"),
            machine_overhead_rate_per_hr: dec("40.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        },
        WorkCenterRecord {
            id: "WC-DE-CNC".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            code: "WC-DE-CNC".into(),
            name: "Weil am Rhein Copper Rail Extrusion & CNC".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("82.00"),
            machine_overhead_rate_per_hr: dec("55.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-WIND-DE01".into()],
        },
        WorkCenterRecord {
            id: "WC-DE-ASM".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            code: "WC-DE-ASM".into(),
            name: "Weil am Rhein Slip-Ring Cleanroom Assembly".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("76.00"),
            machine_overhead_rate_per_hr: dec("35.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        },
        WorkCenterRecord {
            id: "WC-MX-HARN".into(),
            company: CompanyCode::new("MX01"),
            plant_id: PlantId::new("MX-01"),
            code: "WC-MX-HARN".into(),
            name: "Monterrey Festoon Harness Cut & Crimp".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("420.00"),
            machine_overhead_rate_per_hr: dec("180.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        },
        WorkCenterRecord {
            id: "WC-MX-ASM".into(),
            company: CompanyCode::new("MX01"),
            plant_id: PlantId::new("MX-01"),
            code: "WC-MX-ASM".into(),
            name: "Monterrey Festoon Trolley Final Assembly".into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 1,
            labor_rate_per_hr: dec("460.00"),
            machine_overhead_rate_per_hr: dec("210.00"),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        },
    ]
}

fn routing_op(seq: u32, wc: &str, name: &str, setup: &str, run: &str) -> RoutingOpRecord {
    RoutingOpRecord {
        op_seq: seq,
        name: name.into(),
        work_center_id: wc.into(),
        setup_minutes: dec(setup),
        run_minutes_per_unit: dec(run),
        is_outside_process: false,
        subcontract_vendor_id: None,
        outside_min_lot_charge: None,
        outside_per_unit_charge: None,
        inspection_plan_id: None,
    }
}

fn build_master_routings() -> Vec<RoutingRecord> {
    vec![
        RoutingRecord {
            id: "RTG-US-MCR600".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            item_id: PartId::new("VT-MCR-600-ATEX"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-US-ASM",
                    "Mount IEC100 gearmotor, 600mm drum & slip ring",
                    "30",
                    "90",
                ),
                routing_op(
                    20,
                    "WC-US-TEST",
                    "ATEX Zone 1 dielectric Hi-Pot & pull torque FAT",
                    "20",
                    "45",
                ),
            ],
        },
        RoutingRecord {
            id: "RTG-US-MCR800".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            item_id: PartId::new("VT-MCR-800-ATEX"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-US-ASM",
                    "Mount IEC132 gearmotor, 800mm heavy drum & slip ring",
                    "45",
                    "120",
                ),
                routing_op(
                    20,
                    "WC-US-TEST",
                    "ATEX Zone 1 heavy port-crane load test",
                    "30",
                    "60",
                ),
            ],
        },
        RoutingRecord {
            id: "RTG-US-ETO-CRANE".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            item_id: PartId::new("VT-PORT-CRANE-SYS"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-US-FAB",
                    "Fabricate STS crane festoon brackets & copper busbar skids",
                    "60",
                    "240",
                ),
                routing_op(
                    20,
                    "WC-US-TEST",
                    "Full STS port-crane electrification FAT",
                    "45",
                    "120",
                ),
            ],
        },
        RoutingRecord {
            id: "RTG-DE-SLIPRING".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            item_id: PartId::new("VT-SLIPRING-8P"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-DE-CNC",
                    "Machine copper slip-ring rotor & insulation sleeves",
                    "25",
                    "55",
                ),
                routing_op(
                    20,
                    "WC-DE-ASM",
                    "Assemble silver-graphite brush blocks & ATEX housing",
                    "15",
                    "40",
                ),
            ],
        },
        RoutingRecord {
            id: "RTG-DE-RAIL".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            item_id: PartId::new("VT-CR-4P-400A"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-DE-CNC",
                    "Cut & punch 4-pole 400A copper busbar & PVC shroud",
                    "20",
                    "35",
                ),
                routing_op(
                    20,
                    "WC-DE-ASM",
                    "Fit collector trolley shoes & hanger clamps",
                    "15",
                    "25",
                ),
            ],
        },
        RoutingRecord {
            id: "RTG-MX-TROLLEY".into(),
            company: CompanyCode::new("MX01"),
            plant_id: PlantId::new("MX-01"),
            item_id: PartId::new("VT-FESTOON-TROLLEY"),
            revision: Revision::new("A"),
            ops: vec![
                routing_op(
                    10,
                    "WC-MX-HARN",
                    "Cut & terminate 400V festoon harness leads",
                    "20",
                    "30",
                ),
                routing_op(
                    20,
                    "WC-MX-ASM",
                    "Assemble I-beam steel trolley, rollers & neoprene saddle",
                    "15",
                    "35",
                ),
            ],
        },
    ]
}

fn build_master_vendors() -> Vec<VendorRecord> {
    vec![
        VendorRecord {
            id: VendorId::new("VEND-MCM-US"),
            company: CompanyCode::new("US01"),
            code: "VEND-MCM-US".into(),
            name: "Midwest Copper Metals LLC".into(),
            email: Some("orders@midwestcopper.example".into()),
            phone: Some("+1-402-555-0210".into()),
            address: Some(PostalAddress {
                street: "880 Mill Road".into(),
                street2: None,
                city: "Omaha".into(),
                state: "NE".into(),
                postal_code: "68110".into(),
                country_iso2: "US".into(),
            }),
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: Some("47-8812345".into()),
            legal_entity_type: Some("LLC".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("VEND-OMAHA-STEEL-US"),
            company: CompanyCode::new("US01"),
            code: "VEND-OMAHA-STEEL-US".into(),
            name: "Heartland Structural Steel Fab Inc.".into(),
            email: Some("estimating@heartlandsteel.example".into()),
            phone: Some("+1-402-555-0222".into()),
            address: Some(PostalAddress {
                street: "2150 Foundry Way".into(),
                street2: None,
                city: "Omaha".into(),
                state: "NE".into(),
                postal_code: "68107".into(),
                country_iso2: "US".into(),
            }),
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: Some("47-7711223".into()),
            legal_entity_type: Some("Corporation".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("VEND-NORDDRIVE-DE"),
            company: CompanyCode::new("DE01"),
            code: "VEND-NORDDRIVE-DE".into(),
            name: "NordDrive Industrial GmbH".into(),
            email: Some("vertrieb@norddrive.example".into()),
            phone: Some("+49-4532-55510".into()),
            address: Some(PostalAddress {
                street: "Getriebestrasse 10".into(),
                street2: None,
                city: "Bargteheide".into(),
                state: "SH".into(),
                postal_code: "22941".into(),
                country_iso2: "DE".into(),
            }),
            currency: Currency::EUR,
            payment_terms_days: 30,
            tax_id_tin: Some("DE555444333".into()),
            legal_entity_type: Some("GmbH".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("VEND-SCHWARZWALD-DE"),
            company: CompanyCode::new("DE01"),
            code: "VEND-SCHWARZWALD-DE".into(),
            name: "Schwarzwald Carbon AG".into(),
            email: Some("sales@schwarzwald-carbon.example".into()),
            phone: Some("+49-761-55580".into()),
            address: Some(PostalAddress {
                street: "Kohlenweg 4".into(),
                street2: None,
                city: "Freiburg".into(),
                state: "BW".into(),
                postal_code: "79108".into(),
                country_iso2: "DE".into(),
            }),
            currency: Currency::EUR,
            payment_terms_days: 30,
            tax_id_tin: Some("DE444333222".into()),
            legal_entity_type: Some("AG".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("VEND-RHEINKABEL-DE"),
            company: CompanyCode::new("DE01"),
            code: "VEND-RHEINKABEL-DE".into(),
            name: "RheinKabel Werk GmbH".into(),
            email: Some("orders@rheinkabel.example".into()),
            phone: Some("+49-711-55590".into()),
            address: Some(PostalAddress {
                street: "Kabelallee 25".into(),
                street2: None,
                city: "Stuttgart".into(),
                state: "BW".into(),
                postal_code: "70565".into(),
                country_iso2: "DE".into(),
            }),
            currency: Currency::EUR,
            payment_terms_days: 30,
            tax_id_tin: Some("DE333222111".into()),
            legal_entity_type: Some("GmbH".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("VEND-ACERO-MX"),
            company: CompanyCode::new("MX01"),
            code: "VEND-ACERO-MX".into(),
            name: "Aceros y Troquelados de Monterrey SA de CV".into(),
            email: Some("ventas@acerosmty.example".into()),
            phone: Some("+52-81-5554-2200".into()),
            address: Some(PostalAddress {
                street: "Blvd. Acero 900".into(),
                street2: None,
                city: "Monterrey".into(),
                state: "NL".into(),
                postal_code: "64510".into(),
                country_iso2: "MX".into(),
            }),
            currency: Currency::MXN,
            payment_terms_days: 30,
            tax_id_tin: Some("ATM180405KL9".into()),
            legal_entity_type: Some("SA de CV".into()),
            track_1099: false,
            form_1099_type: Default::default(),
            default_expense_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
            is_subcontractor: false,
            intercompany_partner: None,
        },
    ]
}

fn build_master_customers() -> Vec<CustomerRecord> {
    vec![
        CustomerRecord {
            id: CustomerId::new("CUST-US-OMAHA-TAX"),
            company: CompanyCode::new("US01"),
            code: "CUST-US-OMAHA-TAX".into(),
            name: "Midwest Intermodal Terminals LLC".into(),
            email: Some("ap@midwestintermodal.example".into()),
            phone: Some("+1-402-555-0301".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "4500 Dodge St".into(),
                street2: None,
                city: "Omaha".into(),
                state: "NE".into(),
                postal_code: "68106".into(),
                country_iso2: "US".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("1500000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-US-HEARTLAND-EX"),
            company: CompanyCode::new("US01"),
            code: "CUST-US-HEARTLAND-EX".into(),
            name: "Heartland Crane & Hoist Corp.".into(),
            email: Some("ap@heartlandcrane.example".into()),
            phone: Some("+1-402-555-0302".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "8800 West Dodge Rd".into(),
                street2: None,
                city: "Omaha".into(),
                state: "NE".into(),
                postal_code: "68114".into(),
                country_iso2: "US".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("2000000.00")),
            tax_exempt: true,
            exemption_cert_no: Some("NE-MFG-2026-VT01".into()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-US-TACOMA-PORT"),
            company: CompanyCode::new("US01"),
            code: "CUST-US-TACOMA-PORT".into(),
            name: "Pacific Northwest Port Authority Terminals".into(),
            email: Some("capitalprojects@pnwport.example".into()),
            phone: Some("+1-253-555-0400".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "1 Sitcum Plaza".into(),
                street2: None,
                city: "Tacoma".into(),
                state: "WA".into(),
                postal_code: "98421".into(),
                country_iso2: "US".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("3000000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-DE-STUTTGART"),
            company: CompanyCode::new("DE01"),
            code: "CUST-DE-STUTTGART".into(),
            name: "Stuttgart Kranbau Automation AG".into(),
            email: Some("rechnungen@stuttgart-kranbau.example".into()),
            phone: Some("+49-711-555200".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "Koenigstrasse 42".into(),
                street2: None,
                city: "Stuttgart".into(),
                state: "BW".into(),
                postal_code: "70173".into(),
                country_iso2: "DE".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("1200000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-FR-LYON"),
            company: CompanyCode::new("DE01"),
            code: "CUST-FR-LYON".into(),
            name: "Lyon Port Systems SAS".into(),
            email: Some("ap@lyon-portsystems.example".into()),
            phone: Some("+33-4-7255-0100".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "Rue Industrielle 12".into(),
                street2: None,
                city: "Lyon".into(),
                state: String::new(),
                postal_code: "69002".into(),
                country_iso2: "FR".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("900000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-MX-MONTERREY"),
            company: CompanyCode::new("MX01"),
            code: "CUST-MX-MONTERREY".into(),
            name: "GRUAS PORTUARIAS DEL NORESTE SA DE CV".into(),
            email: Some("cuentas@gruasnoreste.example".into()),
            phone: Some("+52-81-5558-1900".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "Parque Industrial Norte 220".into(),
                street2: None,
                city: "San Nicolas de los Garza".into(),
                state: "NL".into(),
                postal_code: "65000".into(),
                country_iso2: "MX".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("20000000.00")),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("CUST-MX-EXPORT-US"),
            company: CompanyCode::new("MX01"),
            code: "CUST-MX-EXPORT-US".into(),
            name: "GULF COAST CRANE LOGISTICS INC".into(),
            email: Some("ap@gulfcoastcrane.example".into()),
            phone: Some("+1-713-555-0900".into()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "900 Port Terminal Way".into(),
                street2: None,
                city: "Houston".into(),
                state: "TX".into(),
                postal_code: "77002".into(),
                country_iso2: "US".into(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("1000000.00")),
            tax_exempt: true,
            exemption_cert_no: Some("TX-EXP-2026".into()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
    ]
}

fn pir_break(min_qty: &str, price: &str, ccy: Currency, lead_days: u32) -> PirBreak {
    PirBreak {
        min_qty: dec(min_qty),
        unit_price_6dp: dec(price),
        currency: ccy,
        lead_time_days: Some(lead_days),
    }
}

fn build_master_items() -> Vec<ItemRecord> {
    let mut items = Vec::new();

    // Helper for clean ItemRecord construction
    let make_item = |id: &str,
                     company: &str,
                     name: &str,
                     desc: &str,
                     kind: ItemKind,
                     base_unit: Unit,
                     std_cost: &str,
                     sell_price: &str,
                     inv_acct: &str,
                     plant_mrp: BTreeMap<String, PlantMrpSettings>| ItemRecord {
        id: PartId::new(id),
        company: CompanyCode::new(company),
        sku: id.to_string(),
        name: name.to_string(),
        description: desc.to_string(),
        kind,
        base_unit,
        uom_conversions: Vec::new(),
        standard_unit_cost_6dp: dec(std_cost),
        default_sell_price: dec(sell_price),
        revenue_account: Some(AccountCode::new(accounts::PRODUCT_REVENUE)),
        cogs_account: Some(AccountCode::new(accounts::COGS)),
        inventory_account: Some(AccountCode::new(inv_acct)),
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
    };

    // 1. VT-MCR-600-ATEX (US-01 FG, Strategy 40, EX)
    items.push(make_item(
        "VT-MCR-600-ATEX",
        "US01",
        "VoltTrack ATEX Zone 1 Motorized Cable Reel 600mm",
        "600mm motorized heavy cable reel with IEC100 ATEX gearmotor and 8-pole slip ring",
        ItemKind::Manufactured,
        Unit::Ea,
        "3800.000000",
        "9850.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "M01".into(),
                planning_strategy: MasterPlanningStrategy::PlanningWithFinalAssembly40,
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("2"),
                lead_time_days: 5,
                planning_time_fence_days: 5,
                gr_processing_days: 1,
                ..Default::default()
            },
        )]),
    ));

    // 2. VT-MCR-800-ATEX (US-01 FG, Strategy 20 MTO/ETO, EX)
    items.push(make_item(
        "VT-MCR-800-ATEX",
        "US01",
        "VoltTrack Heavy ATEX Zone 1 Motorized Cable Reel 800mm",
        "800mm heavy port-crane cable reel with IEC132 ATEX gearmotor",
        ItemKind::Manufactured,
        Unit::Ea,
        "5600.000000",
        "14800.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "M01".into(),
                planning_strategy: MasterPlanningStrategy::MakeToOrder20,
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("1"),
                lead_time_days: 7,
                gr_processing_days: 1,
                ..Default::default()
            },
        )]),
    ));

    // 3. VT-PORT-CRANE-SYS (US-01 ETO FG)
    items.push(make_item(
        "VT-PORT-CRANE-SYS",
        "US01",
        "VoltTrack STS Port-Crane Electrification System",
        "Engineered-to-order ship-to-shore crane reel, bracket, and busbar electrification package",
        ItemKind::Manufactured,
        Unit::Ea,
        "28500.000000",
        "44000.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "E01".into(),
                planning_strategy: MasterPlanningStrategy::MakeToOrder20,
                lot_sizing: MrpLotSizing::EX,
                safety_stock: Decimal::ZERO,
                lead_time_days: 14,
                ..Default::default()
            },
        )]),
    ));

    // 4. VT-SLIPRING-8P (DE-01 Manufactured FG + US-01 SOBSL=40 STO Transfer from DE-01!)
    items.push(make_item(
        "VT-SLIPRING-8P",
        "DE01",
        "8-Pole 400A ATEX Rotary Slip Ring Assembly",
        "Precision silver-graphite 8-pole rotary slip ring built in DE-01 and STO-transferred to US-01",
        ItemKind::Manufactured,
        Unit::Ea,
        "520.000000",
        "2100.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([
            (
                "DE-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "D01".into(),
                    planning_strategy: MasterPlanningStrategy::MakeToStock10,
                    lot_sizing: MrpLotSizing::FX,
                    fixed_lot_size: Some(dec("8")),
                    safety_stock: dec("4"),
                    lead_time_days: 6,
                    ..Default::default()
                },
            ),
            (
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "M01".into(),
                    planning_strategy: MasterPlanningStrategy::MakeToStock10,
                    lot_sizing: MrpLotSizing::EX,
                    safety_stock: dec("2"),
                    lead_time_days: 7,
                    special_procurement: SpecialProcurement::StoTransfer40,
                    source_plant: Some(PlantId::new("DE-01")),
                    preferred_vendor_id: Some(VendorId::new("VEND-OMAHA-STEEL-US")),
                    pir_price_breaks: vec![
                        pir_break("2", "920.000000", Currency::USD, 28),
                        pir_break("10", "860.000000", Currency::USD, 28),
                    ],
                    ..Default::default()
                },
            ),
        ]),
    ));

    // 5. VT-CR-4P-400A (DE-01 FG, FX=10)
    items.push(make_item(
        "VT-CR-4P-400A",
        "DE01",
        "4-Pole 400A Enclosed Copper Conductor Rail Assembly",
        "Shrouded 4-pole 400A copper busbar conductor rail built in Weil am Rhein",
        ItemKind::Manufactured,
        Unit::Ea,
        "390.000000",
        "1650.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "DE-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "D01".into(),
                planning_strategy: MasterPlanningStrategy::MakeToStock10,
                lot_sizing: MrpLotSizing::FX,
                fixed_lot_size: Some(dec("10")),
                safety_stock: dec("6"),
                lead_time_days: 4,
                ..Default::default()
            },
        )]),
    ));

    // 6. VT-FESTOON-TROLLEY (MX-01 FG, FX=10)
    items.push(make_item(
        "VT-FESTOON-TROLLEY",
        "MX01",
        "I-Beam Port Crane Festoon Cable Trolley",
        "Heavy I-beam steel festoon trolley with 400V cable saddle assembled in Monterrey",
        ItemKind::Manufactured,
        Unit::Ea,
        "260.000000",
        "18500.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "MX-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "X01".into(),
                planning_strategy: MasterPlanningStrategy::MakeToStock10,
                lot_sizing: MrpLotSizing::FX,
                fixed_lot_size: Some(dec("10")),
                safety_stock: dec("5"),
                lead_time_days: 4,
                ..Default::default()
            },
        )]),
    ));

    // 7. VT-MOTOR-IEC100
    items.push(make_item(
        "VT-MOTOR-IEC100",
        "US01",
        "ATEX IEC100 Helical Geared Drive Motor",
        "NordDrive Zone 1 explosion-proof IEC100 drive motor",
        ItemKind::Purchased,
        Unit::Ea,
        "1180.000000",
        "1850.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "B01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("4"),
                lead_time_days: 14,
                preferred_vendor_id: Some(VendorId::new("VEND-NORDDRIVE-DE")),
                pir_price_breaks: vec![
                    pir_break("2", "1150.000000", Currency::EUR, 14),
                    pir_break("10", "1080.000000", Currency::EUR, 14),
                ],
                ..Default::default()
            },
        )]),
    ));

    // 8. VT-MOTOR-IEC132
    items.push(make_item(
        "VT-MOTOR-IEC132",
        "US01",
        "ATEX IEC132 High-Torque Geared Drive Motor",
        "NordDrive Zone 1 heavy IEC132 crane reel drive motor",
        ItemKind::Purchased,
        Unit::Ea,
        "1650.000000",
        "2600.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "B01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("2"),
                lead_time_days: 18,
                preferred_vendor_id: Some(VendorId::new("VEND-NORDDRIVE-DE")),
                pir_price_breaks: vec![
                    pir_break("1", "1620.000000", Currency::EUR, 18),
                    pir_break("5", "1520.000000", Currency::EUR, 18),
                ],
                ..Default::default()
            },
        )]),
    ));

    // 9. VT-DRUM-600
    items.push(make_item(
        "VT-DRUM-600",
        "US01",
        "600mm Welded Steel Cable Drum Flange",
        "Powder-coated structural steel 600mm reel drum",
        ItemKind::Purchased,
        Unit::Ea,
        "490.000000",
        "890.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "B01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("3"),
                lead_time_days: 12,
                preferred_vendor_id: Some(VendorId::new("VEND-OMAHA-STEEL-US")),
                pir_price_breaks: vec![
                    pir_break("2", "540.000000", Currency::USD, 12),
                    pir_break("10", "490.000000", Currency::USD, 12),
                ],
                ..Default::default()
            },
        )]),
    ));

    // 10. VT-DRUM-800
    items.push(make_item(
        "VT-DRUM-800",
        "US01",
        "800mm Heavy Port-Crane Steel Cable Drum",
        "Marine-grade 800mm wide-flange welded steel cable drum",
        ItemKind::Purchased,
        Unit::Ea,
        "720.000000",
        "1290.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "B01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("2"),
                lead_time_days: 14,
                preferred_vendor_id: Some(VendorId::new("VEND-OMAHA-STEEL-US")),
                pir_price_breaks: vec![
                    pir_break("1", "780.000000", Currency::USD, 14),
                    pir_break("5", "720.000000", Currency::USD, 14),
                ],
                ..Default::default()
            },
        )]),
    ));

    // 11. VT-CRANE-BRACKET (US-01 ETO ProjectQStock component)
    items.push(make_item(
        "VT-CRANE-BRACKET",
        "US01",
        "STS Crane Heavy Structural Mounting Bracket",
        "Laser-cut gusseted mounting bracket for ETO ship-to-shore cranes",
        ItemKind::Purchased,
        Unit::Ea,
        "310.000000",
        "580.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::PD,
                mrp_controller: "E01".into(),
                planning_strategy: MasterPlanningStrategy::MakeToOrder20,
                lot_sizing: MrpLotSizing::EX,
                safety_stock: Decimal::ZERO,
                lead_time_days: 14,
                preferred_vendor_id: Some(VendorId::new("VEND-OMAHA-STEEL-US")),
                pir_price_breaks: vec![
                    pir_break("5", "340.000000", Currency::USD, 14),
                    pir_break("20", "310.000000", Currency::USD, 14),
                ],
                ..Default::default()
            },
        )]),
    ));

    // 12. VT-CU-BUSBAR (Multi-plant DE-01 + US-01)
    items.push(make_item(
        "VT-CU-BUSBAR",
        "DE01",
        "Electrolytic Copper Busbar 40x10mm",
        "High-conductivity C11000 electrolytic copper conductor bar",
        ItemKind::Purchased,
        Unit::M,
        "38.000000",
        "72.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([
            (
                "DE-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "D02".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("20")),
                    safety_stock: dec("40"),
                    lead_time_days: 10,
                    preferred_vendor_id: Some(VendorId::new("VEND-MCM-US")),
                    pir_price_breaks: vec![
                        pir_break("20", "44.000000", Currency::USD, 10),
                        pir_break("100", "40.000000", Currency::USD, 10),
                        pir_break("300", "38.000000", Currency::USD, 10),
                    ],
                    ..Default::default()
                },
            ),
            (
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B01".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("20")),
                    safety_stock: dec("20"),
                    lead_time_days: 10,
                    preferred_vendor_id: Some(VendorId::new("VEND-MCM-US")),
                    pir_price_breaks: vec![
                        pir_break("20", "44.000000", Currency::USD, 10),
                        pir_break("100", "40.000000", Currency::USD, 10),
                    ],
                    ..Default::default()
                },
            ),
        ]),
    ));

    // 13. VT-CABLE-400V (Multi-plant US-01 + DE-01 + MX-01!)
    items.push(make_item(
        "VT-CABLE-400V",
        "US01",
        "PUR-HF 400V Reeling & Festoon Power Cable",
        "Torsion-resistant 4G16 PUR-HF crane reeling cable stocked independently at US-01, DE-01, MX-01",
        ItemKind::Purchased,
        Unit::M,
        "19.500000",
        "36.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([
            (
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B01".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("100")),
                    safety_stock: dec("200"),
                    lead_time_days: 10,
                    preferred_vendor_id: Some(VendorId::new("VEND-RHEINKABEL-DE")),
                    pir_price_breaks: vec![
                        pir_break("100", "18.000000", Currency::EUR, 10),
                        pir_break("500", "16.500000", Currency::EUR, 10),
                    ],
                    ..Default::default()
                },
            ),
            (
                "DE-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "D02".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("100")),
                    safety_stock: dec("50"),
                    lead_time_days: 10,
                    preferred_vendor_id: Some(VendorId::new("VEND-RHEINKABEL-DE")),
                    pir_price_breaks: vec![
                        pir_break("100", "18.000000", Currency::EUR, 10),
                        pir_break("500", "16.500000", Currency::EUR, 10),
                    ],
                    ..Default::default()
                },
            ),
            (
                "MX-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "X02".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("100")),
                    safety_stock: dec("40"),
                    lead_time_days: 8,
                    preferred_vendor_id: Some(VendorId::new("VEND-ACERO-MX")),
                    pir_price_breaks: vec![
                        pir_break("100", "340.000000", Currency::MXN, 8),
                        pir_break("400", "310.000000", Currency::MXN, 8),
                    ],
                    ..Default::default()
                },
            ),
        ]),
    ));

    // 14. VT-BRUSH-V4 (Multi-plant DE-01 + US-01!)
    items.push(make_item(
        "VT-BRUSH-V4",
        "DE01",
        "Silver-Graphite Slip-Ring Brush Block V4",
        "Low-wear silver-graphite collector brush block stocked independently at DE-01 and US-01",
        ItemKind::Purchased,
        Unit::Ea,
        "23.500000",
        "49.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([
            (
                "DE-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "D02".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("20")),
                    safety_stock: dec("40"),
                    lead_time_days: 7,
                    preferred_vendor_id: Some(VendorId::new("VEND-SCHWARZWALD-DE")),
                    pir_price_breaks: vec![
                        pir_break("20", "24.000000", Currency::EUR, 7),
                        pir_break("100", "21.500000", Currency::EUR, 7),
                    ],
                    ..Default::default()
                },
            ),
            (
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B01".into(),
                    lot_sizing: MrpLotSizing::PK,
                    rounding_value: Some(dec("20")),
                    safety_stock: dec("10"),
                    lead_time_days: 9,
                    preferred_vendor_id: Some(VendorId::new("VEND-SCHWARZWALD-DE")),
                    pir_price_breaks: vec![
                        pir_break("20", "24.000000", Currency::EUR, 9),
                        pir_break("100", "21.500000", Currency::EUR, 9),
                    ],
                    ..Default::default()
                },
            ),
        ]),
    ));

    // 15. VT-ADAPT-KIT-MCR4 (US-01 VB reorder-point spare adapter kit)
    items.push(make_item(
        "VT-ADAPT-KIT-MCR4",
        "US01",
        "MCR4 Brush-Holder Field Retrofit Adapter Kit",
        "Field-service ECO supersession mounting adapter kit for legacy reels",
        ItemKind::Purchased,
        Unit::Ea,
        "145.000000",
        "295.00",
        accounts::INVENTORY_RAW,
        BTreeMap::from([(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::VB,
                mrp_controller: "S01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: dec("5"),
                lead_time_days: 7,
                preferred_vendor_id: Some(VendorId::new("VEND-OMAHA-STEEL-US")),
                ..Default::default()
            },
        )]),
    ));

    // 16. DOC-MANUAL-DE (DE-01 ND non-MRP technical manual)
    items.push(make_item(
        "DOC-MANUAL-DE",
        "DE01",
        "Gedrucktes Technisches Betriebshandbuch",
        "Printed German ATEX operating manual (7% reduced VAT category)",
        ItemKind::Purchased,
        Unit::Ea,
        "12.000000",
        "65.00",
        accounts::INVENTORY_FG,
        BTreeMap::from([(
            "DE-01".to_string(),
            PlantMrpSettings {
                mrp_type: MasterMrpType::ND,
                mrp_controller: "D01".into(),
                lot_sizing: MrpLotSizing::EX,
                safety_stock: Decimal::ZERO,
                lead_time_days: 3,
                ..Default::default()
            },
        )]),
    ));

    items
}

fn bom_line(part: &str, qty: &str, unit: Unit, scrap_pct: &str) -> BomLineRecord {
    BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit,
        component_scrap_pct: dec(scrap_pct),
        is_phantom: false,
        operation_seq: Some(10),
        is_optional: false,
        effective_from: None,
        effective_to: None,
        alt_group: None,
        usage_probability_pct: None,
        is_co_product: false,
        is_by_product: false,
    }
}

fn build_master_boms(as_of: NaiveDate) -> Vec<BomRecord> {
    let valid_from = Some(as_of - Duration::days(365));
    vec![
        BomRecord {
            id: "BOM-US-MCR600".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            parent_item_id: PartId::new("VT-MCR-600-ATEX"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("VT-MOTOR-IEC100", "1", Unit::Ea, "0"),
                bom_line("VT-DRUM-600", "1", Unit::Ea, "0"),
                bom_line("VT-SLIPRING-8P", "1", Unit::Ea, "0"),
                bom_line("VT-CABLE-400V", "60", Unit::M, "2.0"),
            ],
        },
        BomRecord {
            id: "BOM-US-MCR800".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            parent_item_id: PartId::new("VT-MCR-800-ATEX"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("VT-MOTOR-IEC132", "1", Unit::Ea, "0"),
                bom_line("VT-DRUM-800", "1", Unit::Ea, "0"),
                bom_line("VT-SLIPRING-8P", "1", Unit::Ea, "0"),
                bom_line("VT-CABLE-400V", "130", Unit::M, "2.0"),
            ],
        },
        BomRecord {
            id: "BOM-US-ETO-CRANE".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            parent_item_id: PartId::new("VT-PORT-CRANE-SYS"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("VT-MCR-800-ATEX", "1", Unit::Ea, "0"),
                bom_line("VT-CRANE-BRACKET", "4", Unit::Ea, "0"),
                bom_line("VT-CU-BUSBAR", "20", Unit::M, "3.0"),
            ],
        },
        BomRecord {
            id: "BOM-DE-SLIPRING".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            parent_item_id: PartId::new("VT-SLIPRING-8P"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("VT-CU-BUSBAR", "4", Unit::M, "5.0"),
                bom_line("VT-BRUSH-V4", "8", Unit::Ea, "0"),
            ],
        },
        BomRecord {
            id: "BOM-DE-RAIL".into(),
            company: CompanyCode::new("DE01"),
            plant_id: PlantId::new("DE-01"),
            parent_item_id: PartId::new("VT-CR-4P-400A"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("VT-CU-BUSBAR", "4", Unit::M, "3.0"),
                bom_line("VT-BRUSH-V4", "4", Unit::Ea, "0"),
            ],
        },
        BomRecord {
            id: "BOM-MX-TROLLEY".into(),
            company: CompanyCode::new("MX01"),
            plant_id: PlantId::new("MX-01"),
            parent_item_id: PartId::new("VT-FESTOON-TROLLEY"),
            revision: Revision::new("A"),
            alt_bom: "01".into(),
            valid_from,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("VT-CABLE-400V", "12", Unit::M, "0")],
        },
    ]
}

// ============================================================================
// Internal Seeders — EventStore Sourcing, Sales, Stock, POs, SOs, WOs, PM
// ============================================================================

fn seed_sourcing_catalog_events(
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<usize> {
    let mut cat = SourcingCatalog::new();
    let eff = as_of - Duration::days(30);
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let mx01 = CompanyCode::new("MX01");

    let vendors: Vec<(CompanyCode, Vendor)> = vec![
        (
            us01.clone(),
            Vendor {
                id: VendorId::from("VEND-MCM-US"),
                name: "Midwest Copper Metals LLC".into(),
                country: "US".into(),
                tax_id: Some("47-8812345".into()),
                default_currency: Currency::USD,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("orders@midwestcopper.example".into()),
                notes: Some("Primary US copper busbar mill".into()),
            },
        ),
        (
            us01.clone(),
            Vendor {
                id: VendorId::from("VEND-OMAHA-STEEL-US"),
                name: "Heartland Structural Steel Fab Inc.".into(),
                country: "US".into(),
                tax_id: Some("47-7711223".into()),
                default_currency: Currency::USD,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("estimating@heartlandsteel.example".into()),
                notes: None,
            },
        ),
        (
            de01.clone(),
            Vendor {
                id: VendorId::from("VEND-NORDDRIVE-DE"),
                name: "NordDrive Industrial GmbH".into(),
                country: "DE".into(),
                tax_id: Some("DE555444333".into()),
                default_currency: Currency::EUR,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("vertrieb@norddrive.example".into()),
                notes: Some("ATEX Zone 1 IEC gearmotors".into()),
            },
        ),
        (
            de01.clone(),
            Vendor {
                id: VendorId::from("VEND-SCHWARZWALD-DE"),
                name: "Schwarzwald Carbon AG".into(),
                country: "DE".into(),
                tax_id: Some("DE444333222".into()),
                default_currency: Currency::EUR,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("sales@schwarzwald-carbon.example".into()),
                notes: None,
            },
        ),
        (
            de01.clone(),
            Vendor {
                id: VendorId::from("VEND-RHEINKABEL-DE"),
                name: "RheinKabel Werk GmbH".into(),
                country: "DE".into(),
                tax_id: Some("DE333222111".into()),
                default_currency: Currency::EUR,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("orders@rheinkabel.example".into()),
                notes: None,
            },
        ),
        (
            mx01.clone(),
            Vendor {
                id: VendorId::from("VEND-ACERO-MX"),
                name: "Aceros y Troquelados de Monterrey SA de CV".into(),
                country: "MX".into(),
                tax_id: Some("ATM180405KL9".into()),
                default_currency: Currency::MXN,
                payment_terms: "Net 30".into(),
                preferred_rank: 1,
                active: true,
                email: Some("ventas@acerosmty.example".into()),
                notes: None,
            },
        ),
    ];

    for (co, v) in vendors {
        cat.upsert_vendor(v, &co, None, actor, store, V2_SEED_WRITER)?;
    }

    let pirs: Vec<(CompanyCode, PurchasingInfoRecord)> = vec![
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-MCM-CU".into(),
                vendor_id: VendorId::from("VEND-MCM-US"),
                part_id: PartId::from("VT-CU-BUSBAR"),
                vendor_part_number: Some("MCM-CU-40X10".into()),
                unit: Unit::M,
                currency: Currency::USD,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("20"), unit_price: dec("44.00") },
                    PriceBreak { min_qty: dec("100"), unit_price: dec("40.00") },
                    PriceBreak { min_qty: dec("300"), unit_price: dec("38.00") },
                ],
                pack_size: dec("10"),
                moq: dec("20"),
                lead_days: 10,
                preferred_rank: 1,
                country: "US".into(),
                tax_id: Some("47-8812345".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-ND-IEC100".into(),
                vendor_id: VendorId::from("VEND-NORDDRIVE-DE"),
                part_id: PartId::from("VT-MOTOR-IEC100"),
                vendor_part_number: Some("ND-IEC100-EX".into()),
                unit: Unit::Ea,
                currency: Currency::EUR,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("2"), unit_price: dec("1150.00") },
                    PriceBreak { min_qty: dec("10"), unit_price: dec("1080.00") },
                ],
                pack_size: Decimal::ONE,
                moq: dec("2"),
                lead_days: 14,
                preferred_rank: 1,
                country: "DE".into(),
                tax_id: Some("DE555444333".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-ND-IEC132".into(),
                vendor_id: VendorId::from("VEND-NORDDRIVE-DE"),
                part_id: PartId::from("VT-MOTOR-IEC132"),
                vendor_part_number: Some("ND-IEC132-EX".into()),
                unit: Unit::Ea,
                currency: Currency::EUR,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("1"), unit_price: dec("1620.00") },
                    PriceBreak { min_qty: dec("5"), unit_price: dec("1520.00") },
                ],
                pack_size: Decimal::ONE,
                moq: Decimal::ONE,
                lead_days: 18,
                preferred_rank: 1,
                country: "DE".into(),
                tax_id: Some("DE555444333".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            de01.clone(),
            PurchasingInfoRecord {
                id: "PIR-SC-BRUSH".into(),
                vendor_id: VendorId::from("VEND-SCHWARZWALD-DE"),
                part_id: PartId::from("VT-BRUSH-V4"),
                vendor_part_number: Some("SC-AG-V4".into()),
                unit: Unit::Ea,
                currency: Currency::EUR,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("20"), unit_price: dec("24.00") },
                    PriceBreak { min_qty: dec("100"), unit_price: dec("21.50") },
                ],
                pack_size: dec("10"),
                moq: dec("20"),
                lead_days: 7,
                preferred_rank: 1,
                country: "DE".into(),
                tax_id: Some("DE444333222".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            de01,
            PurchasingInfoRecord {
                id: "PIR-RK-CABLE".into(),
                vendor_id: VendorId::from("VEND-RHEINKABEL-DE"),
                part_id: PartId::from("VT-CABLE-400V"),
                vendor_part_number: Some("RK-4G16-REEL".into()),
                unit: Unit::M,
                currency: Currency::EUR,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("100"), unit_price: dec("18.00") },
                    PriceBreak { min_qty: dec("500"), unit_price: dec("16.50") },
                ],
                pack_size: dec("50"),
                moq: dec("100"),
                lead_days: 10,
                preferred_rank: 1,
                country: "DE".into(),
                tax_id: Some("DE333222111".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-HSS-DRUM600".into(),
                vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
                part_id: PartId::from("VT-DRUM-600"),
                vendor_part_number: Some("HSS-DRUM-600".into()),
                unit: Unit::Ea,
                currency: Currency::USD,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("2"), unit_price: dec("540.00") },
                    PriceBreak { min_qty: dec("10"), unit_price: dec("490.00") },
                ],
                pack_size: Decimal::ONE,
                moq: dec("2"),
                lead_days: 12,
                preferred_rank: 1,
                country: "US".into(),
                tax_id: Some("47-7711223".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-HSS-DRUM800".into(),
                vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
                part_id: PartId::from("VT-DRUM-800"),
                vendor_part_number: Some("HSS-DRUM-800".into()),
                unit: Unit::Ea,
                currency: Currency::USD,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("1"), unit_price: dec("780.00") },
                    PriceBreak { min_qty: dec("5"), unit_price: dec("720.00") },
                ],
                pack_size: Decimal::ONE,
                moq: Decimal::ONE,
                lead_days: 14,
                preferred_rank: 1,
                country: "US".into(),
                tax_id: Some("47-7711223".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01.clone(),
            PurchasingInfoRecord {
                id: "PIR-HSS-BRK".into(),
                vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
                part_id: PartId::from("VT-CRANE-BRACKET"),
                vendor_part_number: Some("HSS-CRANE-BRK-A".into()),
                unit: Unit::Ea,
                currency: Currency::USD,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("5"), unit_price: dec("340.00") },
                    PriceBreak { min_qty: dec("20"), unit_price: dec("310.00") },
                ],
                pack_size: Decimal::ONE,
                moq: dec("5"),
                lead_days: 14,
                preferred_rank: 1,
                country: "US".into(),
                tax_id: Some("47-7711223".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            us01,
            PurchasingInfoRecord {
                id: "PIR-HSS-SR8P".into(),
                vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
                part_id: PartId::from("VT-SLIPRING-8P"),
                vendor_part_number: Some("SR-8P-ATEX-EXT".into()),
                unit: Unit::Ea,
                currency: Currency::USD,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("2"), unit_price: dec("920.00") },
                    PriceBreak { min_qty: dec("10"), unit_price: dec("860.00") },
                ],
                pack_size: Decimal::ONE,
                moq: dec("2"),
                lead_days: 28,
                preferred_rank: 1,
                country: "US".into(),
                tax_id: Some("47-7711223".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
        (
            mx01,
            PurchasingInfoRecord {
                id: "PIR-ATM-CABLE".into(),
                vendor_id: VendorId::from("VEND-ACERO-MX"),
                part_id: PartId::from("VT-CABLE-400V"),
                vendor_part_number: Some("ATM-CABLE-4G16".into()),
                unit: Unit::M,
                currency: Currency::MXN,
                price_breaks: vec![
                    PriceBreak { min_qty: dec("100"), unit_price: dec("340.00") },
                    PriceBreak { min_qty: dec("400"), unit_price: dec("310.00") },
                ],
                pack_size: dec("50"),
                moq: dec("100"),
                lead_days: 8,
                preferred_rank: 1,
                country: "MX".into(),
                tax_id: Some("ATM180405KL9".into()),
                valid_from: Some(eff),
                valid_to: None,
                active: true,
            },
        ),
    ];

    let count = pirs.len();
    for (co, pir) in pirs {
        cat.upsert_pir(pir, &co, None, actor, store, V2_SEED_WRITER)?;
    }
    Ok(count)
}

fn seed_sales_catalog_events(
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<()> {
    let mut sales = SalesMasterCatalog::new();
    let eff = as_of - Duration::days(30);

    let customers = [
        CustomerMaster {
            id: CustomerId::from("CUST-US-OMAHA-TAX"),
            company: CompanyCode::from("US01"),
            default_plant: PlantId::from("US-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Midwest Intermodal Terminals LLC".into(),
                tax_id: "81-5520911".into(),
                country_iso2: "US".into(),
                postal_code: "68106".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "4500 Dodge St".into(),
                tax_regime: None,
                email: Some("ap@midwestintermodal.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::USD,
            payment_terms: "Net 30".into(),
            payment_days: 30,
            payment_method: "ACH".into(),
            payment_form: "WIRE".into(),
            buyer_reference: Some("PO-MIDWEST-8821".into()),
            credit_limit: Money::new(dec("1500000.00"), Currency::USD),
            price_list_id: "PL-US-V2".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-US-TACOMA-PORT"),
            company: CompanyCode::from("US01"),
            default_plant: PlantId::from("US-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Pacific Northwest Port Authority Terminals".into(),
                tax_id: "91-6004422".into(),
                country_iso2: "US".into(),
                postal_code: "98421".into(),
                state: "WA".into(),
                city: "Tacoma".into(),
                street: "1 Sitcum Plaza".into(),
                tax_regime: None,
                email: Some("capitalprojects@pnwport.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::USD,
            payment_terms: "Net 30".into(),
            payment_days: 30,
            payment_method: "WIRE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("PORT-TACOMA-PO-2026".into()),
            credit_limit: Money::new(dec("3000000.00"), Currency::USD),
            price_list_id: "PL-US-V2".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-DE-STUTTGART"),
            company: CompanyCode::from("DE01"),
            default_plant: PlantId::from("DE-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Stuttgart Kranbau Automation AG".into(),
                tax_id: "DE987654321".into(),
                country_iso2: "DE".into(),
                postal_code: "70173".into(),
                state: "BW".into(),
                city: "Stuttgart".into(),
                street: "Koenigstrasse 42".into(),
                tax_regime: None,
                email: Some("rechnungen@stuttgart-kranbau.example".into()),
                electronic_address: Some("rechnungen@stuttgart-kranbau.example".into()),
                electronic_scheme: Some("EM".into()),
                exemption_certificate: None,
            },
            currency: Currency::EUR,
            payment_terms: "30 Tage netto".into(),
            payment_days: 30,
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some("991-12345-67".into()),
            credit_limit: Money::new(dec("1200000.00"), Currency::EUR),
            price_list_id: "PL-DE-V2".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-MX-MONTERREY"),
            company: CompanyCode::from("MX01"),
            default_plant: PlantId::from("MX-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "GRUAS PORTUARIAS DEL NORESTE SA DE CV".into(),
                tax_id: "GPN190512XY3".into(),
                country_iso2: "MX".into(),
                postal_code: "65000".into(),
                state: "NL".into(),
                city: "San Nicolas de los Garza".into(),
                street: "Parque Industrial Norte 220".into(),
                tax_regime: Some("601".into()),
                email: Some("cuentas@gruasnoreste.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::MXN,
            payment_terms: "Contado 30 dias".into(),
            payment_days: 30,
            payment_method: "PUE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("G03".into()),
            credit_limit: Money::new(dec("20000000.00"), Currency::MXN),
            price_list_id: "PL-MX-V2".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
    ];
    for c in customers {
        sales.upsert_customer(c, actor, store, V2_SEED_WRITER)?;
    }

    let mut pl_us = PriceList::new("PL-US-V2", "US01 Industrial Motion Price List", Currency::USD);
    pl_us.valid_from = Some(eff);
    pl_us.add_entry(PriceListEntry {
        part_id: PartId::from("VT-MCR-600-ATEX"),
        description: "VoltTrack ATEX Zone 1 Motorized Cable Reel 600mm".into(),
        unit: Unit::Ea,
        base_unit_price: dec("9850.00"),
        volume_tiers: vec![VolumeTier {
            min_qty: dec("5"),
            unit_price: dec("9400.00"),
        }],
        max_discount_pct: dec("15.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_us.add_entry(PriceListEntry {
        part_id: PartId::from("VT-MCR-800-ATEX"),
        description: "VoltTrack Heavy ATEX Zone 1 Motorized Cable Reel 800mm".into(),
        unit: Unit::Ea,
        base_unit_price: dec("14800.00"),
        volume_tiers: vec![VolumeTier {
            min_qty: dec("3"),
            unit_price: dec("14200.00"),
        }],
        max_discount_pct: dec("15.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_us.add_discount_rule(DiscountRule {
        name: "OEM Standard 5%".into(),
        customer_tier: Some(CustomerTier::Oem),
        part_id: None,
        min_qty: None,
        discount_pct: dec("5.00"),
        valid_from: Some(eff),
        valid_to: None,
    })?;
    sales.upsert_price_list(pl_us, &CompanyCode::new("US01"), actor, store, V2_SEED_WRITER)?;

    let mut pl_de = PriceList::new("PL-DE-V2", "DE01 Europe Conductor Rail Price List", Currency::EUR);
    pl_de.valid_from = Some(eff);
    pl_de.add_entry(PriceListEntry {
        part_id: PartId::from("VT-CR-4P-400A"),
        description: "4-Pole 400A Enclosed Copper Conductor Rail Assembly".into(),
        unit: Unit::Ea,
        base_unit_price: dec("1650.00"),
        volume_tiers: vec![VolumeTier {
            min_qty: dec("10"),
            unit_price: dec("1550.00"),
        }],
        max_discount_pct: dec("10.00"),
        commodity_code: Some("26121600".into()),
    })?;
    sales.upsert_price_list(pl_de, &CompanyCode::new("DE01"), actor, store, V2_SEED_WRITER)?;

    let mut pl_mx = PriceList::new("PL-MX-V2", "MX01 Monterrey Festoon Price List", Currency::MXN);
    pl_mx.valid_from = Some(eff);
    pl_mx.add_entry(PriceListEntry {
        part_id: PartId::from("VT-FESTOON-TROLLEY"),
        description: "I-Beam Port Crane Festoon Cable Trolley".into(),
        unit: Unit::Ea,
        base_unit_price: dec("18500.00"),
        volume_tiers: vec![VolumeTier {
            min_qty: dec("10"),
            unit_price: dec("17600.00"),
        }],
        max_discount_pct: dec("10.00"),
        commodity_code: Some("26121600".into()),
    })?;
    sales.upsert_price_list(pl_mx, &CompanyCode::new("MX01"), actor, store, V2_SEED_WRITER)?;

    Ok(())
}

fn build_seed_fx_table(as_of: NaiveDate) -> Result<FxTable> {
    let mut fx = FxTable::new();
    let eff = as_of - Duration::days(30);
    for dt in [eff, as_of] {
        fx.add_rate(Currency::EUR, Currency::USD, dec("1.1000"), dt, "ECB")?;
        fx.add_rate(Currency::USD, Currency::MXN, dec("18.0000"), dt, "BANXICO")?;
        fx.add_rate(Currency::EUR, Currency::MXN, dec("19.8000"), dt, "ECB-CROSS")?;
    }
    Ok(fx)
}

fn build_v2_ledger_policy(fx_table: &FxTable) -> LedgerPolicy {
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer(V2_SEED_WRITER)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    policy.fx_table = fx_table.clone();

    let specs: &[(&str, Unit, InventoryClass, ValuationMethod)] = &[
        ("VT-CU-BUSBAR", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-MOTOR-IEC100", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-MOTOR-IEC132", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-CABLE-400V", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-BRUSH-V4", Unit::Ea, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-ADAPT-KIT-MCR4", Unit::Ea, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-DRUM-600", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-DRUM-800", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-CRANE-BRACKET", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-SLIPRING-8P", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-CR-4P-400A", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-FESTOON-TROLLEY", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-MCR-600-ATEX", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("VT-MCR-800-ATEX", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("VT-PORT-CRANE-SYS", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("DOC-MANUAL-DE", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
    ];

    for &(part_id, unit, inv_class, method) in specs {
        policy.register_part(PartValuationConfig::new(
            part_id,
            unit,
            method,
            inv_class,
            Currency::USD,
        ));
    }
    policy
}

struct SeedGrLine {
    company: &'static str,
    plant: &'static str,
    sloc: &'static str,
    part_id: &'static str,
    qty: &'static str,
    unit: Unit,
    unit_cost: &'static str,
    lot: &'static str,
    wbs: Option<&'static str>,
}

fn seed_opening_stock_101(
    store: &dyn EventStore,
    actor: &Actor,
    policy: &LedgerPolicy,
    as_of: NaiveDate,
) -> Result<usize> {
    let gr_date = as_of - Duration::days(3);
    let receipts: Vec<SeedGrLine> = vec![
        // ---- US01 / US-01 Unrestricted (USD) ----
        SeedGrLine { company: "US01", plant: "US-01", sloc: "FG01", part_id: "VT-MCR-600-ATEX", qty: "4", unit: Unit::Ea, unit_cost: "3800.00", lot: "LOT-US-MCR600-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "FG01", part_id: "VT-MCR-800-ATEX", qty: "2", unit: Unit::Ea, unit_cost: "5600.00", lot: "LOT-US-MCR800-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-MOTOR-IEC100", qty: "8", unit: Unit::Ea, unit_cost: "1180.00", lot: "LOT-US-M100-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-MOTOR-IEC132", qty: "4", unit: Unit::Ea, unit_cost: "1650.00", lot: "LOT-US-M132-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-DRUM-600", qty: "10", unit: Unit::Ea, unit_cost: "490.00", lot: "LOT-US-DRUM600-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-DRUM-800", qty: "5", unit: Unit::Ea, unit_cost: "720.00", lot: "LOT-US-DRUM800-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-SLIPRING-8P", qty: "3", unit: Unit::Ea, unit_cost: "520.00", lot: "LOT-US-SR8P-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-CABLE-400V", qty: "560", unit: Unit::M, unit_cost: "19.50", lot: "LOT-US-CABLE-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-BRUSH-V4", qty: "70", unit: Unit::Ea, unit_cost: "23.50", lot: "LOT-US-BRUSH-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-CU-BUSBAR", qty: "60", unit: Unit::M, unit_cost: "38.00", lot: "LOT-US-CU-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-CRANE-BRACKET", qty: "6", unit: Unit::Ea, unit_cost: "310.00", lot: "LOT-US-BRK-01", wbs: None },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "RAW1", part_id: "VT-ADAPT-KIT-MCR4", qty: "12", unit: Unit::Ea, unit_cost: "145.00", lot: "LOT-US-ADAPT-01", wbs: None },
        // ---- US01 / US-01 Project Q-Stock (WBS-CRANE-2026 — NEVER leaks into Unrestricted!) ----
        SeedGrLine { company: "US01", plant: "US-01", sloc: "Q-PROJ", part_id: "VT-CRANE-BRACKET", qty: "8", unit: Unit::Ea, unit_cost: "310.00", lot: "LOT-US-Q-BRK-01", wbs: Some("WBS-CRANE-2026") },
        SeedGrLine { company: "US01", plant: "US-01", sloc: "Q-PROJ", part_id: "VT-CABLE-400V", qty: "120", unit: Unit::M, unit_cost: "19.50", lot: "LOT-US-Q-CABLE-01", wbs: Some("WBS-CRANE-2026") },
        // ---- DE01 / DE-01 Unrestricted (EUR) ----
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "FG01", part_id: "VT-CR-4P-400A", qty: "14", unit: Unit::Ea, unit_cost: "360.00", lot: "LOT-DE-CR400-01", wbs: None },
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "FG01", part_id: "VT-SLIPRING-8P", qty: "12", unit: Unit::Ea, unit_cost: "480.00", lot: "LOT-DE-SR8P-01", wbs: None },
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "RAW1", part_id: "VT-CU-BUSBAR", qty: "180", unit: Unit::M, unit_cost: "35.00", lot: "LOT-DE-CU-01", wbs: None },
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "RAW1", part_id: "VT-BRUSH-V4", qty: "88", unit: Unit::Ea, unit_cost: "21.50", lot: "LOT-DE-BRUSH-01", wbs: None },
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "RAW1", part_id: "VT-CABLE-400V", qty: "200", unit: Unit::M, unit_cost: "18.00", lot: "LOT-DE-CABLE-01", wbs: None },
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "FG01", part_id: "DOC-MANUAL-DE", qty: "40", unit: Unit::Ea, unit_cost: "12.00", lot: "LOT-DE-DOC-01", wbs: None },
        // ---- DE01 / DE-01 Project Q-Stock (WBS-SIEMENS-DE-01 — NEVER leaks into Unrestricted!) ----
        SeedGrLine { company: "DE01", plant: "DE-01", sloc: "Q-PROJ", part_id: "VT-BRUSH-V4", qty: "30", unit: Unit::Ea, unit_cost: "21.50", lot: "LOT-DE-Q-BRUSH-01", wbs: Some("WBS-SIEMENS-DE-01") },
        // ---- MX01 / MX-01 Unrestricted (MXN) ----
        SeedGrLine { company: "MX01", plant: "MX-01", sloc: "FG01", part_id: "VT-FESTOON-TROLLEY", qty: "12", unit: Unit::Ea, unit_cost: "4500.00", lot: "LOT-MX-TROLLEY-01", wbs: None },
        SeedGrLine { company: "MX01", plant: "MX-01", sloc: "RAW1", part_id: "VT-CABLE-400V", qty: "180", unit: Unit::M, unit_cost: "340.00", lot: "LOT-MX-CABLE-01", wbs: None },
        // ---- MX01 / MX-01 Project Q-Stock (WBS-MX-PORT-01 — NEVER leaks into Unrestricted!) ----
        SeedGrLine { company: "MX01", plant: "MX-01", sloc: "Q-PROJ", part_id: "VT-CABLE-400V", qty: "60", unit: Unit::M, unit_cost: "340.00", lot: "LOT-MX-Q-CABLE-01", wbs: Some("WBS-MX-PORT-01") },
    ];

    let count = receipts.len();
    for (idx, line) in receipts.into_iter().enumerate() {
        let mut req = MovementRequest::goods_receipt_po(
            line.company,
            line.plant,
            line.sloc,
            line.part_id,
            Qty::new(dec(line.qty), line.unit),
            dec(line.unit_cost),
            gr_date,
            format!("GR-V2-OPEN-{}-{:02}", line.plant, idx + 1),
        )
        .with_lot(line.lot);
        if let Some(wbs_str) = line.wbs {
            let wbs = WbsId::new(wbs_str);
            req.bucket = StockBucket::ProjectQStock(wbs.clone());
            req = req.with_wbs(wbs);
        }
        LedgerService::post_movement(store, actor, policy, req).with_context(|| {
            format!(
                "post 101 GR for {} at {} ({})",
                line.part_id, line.plant, line.company
            )
        })?;
    }

    Ok(count)
}

fn seed_open_purchase_orders(
    db: &TenantDb,
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<usize> {
    let order_date = as_of - Duration::days(2);
    struct PoSeed {
        id: &'static str,
        company: &'static str,
        plant: &'static str,
        vendor: &'static str,
        currency: Currency,
        func_currency: Currency,
        fx_rate: Decimal,
        expected_date: NaiveDate,
        lines: Vec<PoLine>,
    }

    let specs = vec![
        PoSeed {
            id: "PO-VT-US-2026-01",
            company: "US01",
            plant: "US-01",
            vendor: "VEND-NORDDRIVE-DE",
            currency: Currency::EUR,
            func_currency: Currency::USD,
            fx_rate: dec("1.1000"),
            expected_date: as_of + Duration::days(14),
            lines: vec![
                PoLine {
                    line_no: 10,
                    part_id: PartId::new("VT-MOTOR-IEC100"),
                    description: "ATEX IEC100 Helical Geared Drive Motor".into(),
                    ordered_qty: dec("10"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: dec("1080.00"),
                    weight_kg_per_unit: Some(dec("48.5")),
                    wbs_id: None,
                    expected_delivery: Some(as_of + Duration::days(14)),
                },
                PoLine {
                    line_no: 20,
                    part_id: PartId::new("VT-MOTOR-IEC132"),
                    description: "ATEX IEC132 High-Torque Geared Drive Motor".into(),
                    ordered_qty: dec("4"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: dec("1520.00"),
                    weight_kg_per_unit: Some(dec("74.0")),
                    wbs_id: None,
                    expected_delivery: Some(as_of + Duration::days(18)),
                },
            ],
        },
        PoSeed {
            id: "PO-VT-US-ETO-01",
            company: "US01",
            plant: "US-01",
            vendor: "VEND-OMAHA-STEEL-US",
            currency: Currency::USD,
            func_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            expected_date: as_of + Duration::days(12),
            lines: vec![PoLine {
                line_no: 10,
                part_id: PartId::new("VT-CRANE-BRACKET"),
                description: "STS Crane Heavy Structural Mounting Bracket (ETO)".into(),
                ordered_qty: dec("6"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("310.00"),
                weight_kg_per_unit: Some(dec("70.0")),
                wbs_id: Some(WbsId::new("WBS-CRANE-2026")),
                expected_delivery: Some(as_of + Duration::days(12)),
            }],
        },
        PoSeed {
            id: "PO-VT-DE-2026-01",
            company: "DE01",
            plant: "DE-01",
            vendor: "VEND-SCHWARZWALD-DE",
            currency: Currency::EUR,
            func_currency: Currency::EUR,
            fx_rate: Decimal::ONE,
            expected_date: as_of + Duration::days(10),
            lines: vec![
                PoLine {
                    line_no: 10,
                    part_id: PartId::new("VT-CU-BUSBAR"),
                    description: "Electrolytic Copper Busbar 40x10mm".into(),
                    ordered_qty: dec("200"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::M,
                    unit_price: dec("35.00"),
                    weight_kg_per_unit: Some(dec("3.6")),
                    wbs_id: None,
                    expected_delivery: Some(as_of + Duration::days(10)),
                },
                PoLine {
                    line_no: 20,
                    part_id: PartId::new("VT-BRUSH-V4"),
                    description: "Silver-Graphite Slip-Ring Brush Block V4".into(),
                    ordered_qty: dec("80"),
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: dec("21.50"),
                    weight_kg_per_unit: Some(dec("0.4")),
                    wbs_id: None,
                    expected_delivery: Some(as_of + Duration::days(7)),
                },
            ],
        },
        PoSeed {
            id: "PO-VT-MX-2026-01",
            company: "MX01",
            plant: "MX-01",
            vendor: "VEND-ACERO-MX",
            currency: Currency::MXN,
            func_currency: Currency::MXN,
            fx_rate: Decimal::ONE,
            expected_date: as_of + Duration::days(8),
            lines: vec![PoLine {
                line_no: 10,
                part_id: PartId::new("VT-CABLE-400V"),
                description: "PUR-HF 400V Reeling & Festoon Power Cable".into(),
                ordered_qty: dec("300"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::M,
                unit_price: dec("340.00"),
                weight_kg_per_unit: Some(dec("0.6")),
                wbs_id: None,
                expected_delivery: Some(as_of + Duration::days(8)),
            }],
        },
    ];

    let count = specs.len();
    for spec in specs {
        let master_lines: Vec<PoLineRecord> = spec
            .lines
            .iter()
            .map(|l| PoLineRecord {
                line_no: l.line_no,
                item_id: l.part_id.clone(),
                description: l.description.clone(),
                unit_cost: l.unit_price,
                unit: l.unit,
                qty_ordered: l.ordered_qty,
                qty_received: Decimal::ZERO,
                require_mtr_cert: false,
                item_category: "stock".to_string(),
                expense_account: None,
                cost_center: None,
                vendor_promise_date: None,
                work_order_id: None,
                wbs_id: None,
                required_date: None,
                vendor_confirmed_date: None,
            })
            .collect();

        let mut po = PurchaseOrder::draft(
            spec.id,
            CompanyCode::new(spec.company),
            PlantId::new(spec.plant),
            VendorId::new(spec.vendor),
            spec.currency,
            spec.func_currency,
            spec.fx_rate,
            None,
            spec.lines,
            actor,
            store,
            V2_SEED_WRITER,
        )
        .with_context(|| format!("draft PO {}", spec.id))?;
        po.approve(actor, store, V2_SEED_WRITER)
            .with_context(|| format!("approve PO {}", spec.id))?;

        let master_rec = PurchaseOrderRecord {
            id: spec.id.to_string(),
            company: CompanyCode::new(spec.company),
            plant_id: PlantId::new(spec.plant),
            vendor_id: VendorId::new(spec.vendor),
            order_date,
            expected_date: Some(spec.expected_date),
            currency: spec.currency,
            is_subcontract: false,
            parent_wo_id: None,
            status: PurchaseOrderStatus::Issued,
            lines: master_lines,
            landed_cost_charges: Vec::new(),
            required_date: None,
            vendor_confirmed_date: None,
            vendor_ack_status: None,
            carrier: None,
            tracking_number: None,
            expedite_notes: Vec::new(),
        };
        db.with_writer_tx(|tx| MasterStore::create(tx, &master_rec).map(|_| ()))
            .with_context(|| format!("persist MasterStore PurchaseOrderRecord {}", spec.id))?;
    }

    Ok(count)
}

fn seed_open_sales_orders(
    db: &TenantDb,
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<usize> {
    let order_date = as_of - Duration::days(1);

    struct SoSeed {
        id: &'static str,
        company: &'static str,
        plant: &'static str,
        customer: &'static str,
        customer_po: &'static str,
        currency: Currency,
        requested_date: NaiveDate,
        lines: Vec<SalesOrderLine>,
    }

    let make_so_line = |line_no: u32,
                        part: &str,
                        desc: &str,
                        qty: &str,
                        price: &str,
                        plant: &str,
                        promised: NaiveDate,
                        wbs: Option<&str>| {
        let q = dec(qty);
        let p = dec(price);
        SalesOrderLine {
            line_no,
            part_id: PartId::new(part),
            description: desc.into(),
            ordered_qty: q,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: p,
            discount_pct: Decimal::ZERO,
            net_unit_price: p,
            line_total: (q * p).round_dp(2),
            commodity_code: Some("26121600".into()),
            wbs_id: wbs.map(WbsId::new),
            source_plant: Some(PlantId::new(plant)),
            fulfillment_path: None,
            promised_date: Some(promised),
        }
    };

    let specs = vec![
        SoSeed {
            id: "SO-VT-US-2026-01",
            company: "US01",
            plant: "US-01",
            customer: "CUST-US-OMAHA-TAX",
            customer_po: "MIDWEST-PO-2026-441",
            currency: Currency::USD,
            requested_date: as_of + Duration::days(25),
            lines: vec![make_so_line(
                10,
                "VT-MCR-600-ATEX",
                "VoltTrack ATEX Zone 1 Motorized Cable Reel 600mm",
                "12",
                "9400.00",
                "US-01",
                as_of + Duration::days(25),
                None,
            )],
        },
        SoSeed {
            id: "SO-VT-US-ETO-01",
            company: "US01",
            plant: "US-01",
            customer: "CUST-US-TACOMA-PORT",
            customer_po: "TACOMA-STS-2026-09",
            currency: Currency::USD,
            requested_date: as_of + Duration::days(32),
            lines: vec![
                make_so_line(
                    10,
                    "VT-MCR-800-ATEX",
                    "VoltTrack Heavy ATEX Zone 1 Motorized Cable Reel 800mm",
                    "4",
                    "14200.00",
                    "US-01",
                    as_of + Duration::days(32),
                    Some("WBS-CRANE-2026"),
                ),
                make_so_line(
                    20,
                    "VT-CRANE-BRACKET",
                    "STS Crane Heavy Structural Mounting Bracket",
                    "10",
                    "580.00",
                    "US-01",
                    as_of + Duration::days(28),
                    Some("WBS-CRANE-2026"),
                ),
            ],
        },
        SoSeed {
            id: "SO-VT-DE-2026-01",
            company: "DE01",
            plant: "DE-01",
            customer: "CUST-DE-STUTTGART",
            customer_po: "SKA-2026-7712",
            currency: Currency::EUR,
            requested_date: as_of + Duration::days(21),
            lines: vec![make_so_line(
                10,
                "VT-CR-4P-400A",
                "4-Pole 400A Enclosed Copper Conductor Rail Assembly",
                "28",
                "1550.00",
                "DE-01",
                as_of + Duration::days(21),
                None,
            )],
        },
        SoSeed {
            id: "SO-VT-MX-2026-01",
            company: "MX01",
            plant: "MX-01",
            customer: "CUST-MX-MONTERREY",
            customer_po: "GPN-2026-305",
            currency: Currency::MXN,
            requested_date: as_of + Duration::days(24),
            lines: vec![make_so_line(
                10,
                "VT-FESTOON-TROLLEY",
                "I-Beam Port Crane Festoon Cable Trolley",
                "30",
                "17600.00",
                "MX-01",
                as_of + Duration::days(24),
                None,
            )],
        },
    ];

    let count = specs.len();
    for spec in specs {
        let master_lines: Vec<SalesOrderLineRecord> = spec
            .lines
            .iter()
            .map(|l| SalesOrderLineRecord {
                line_no: l.line_no,
                item_id: l.part_id.clone(),
                description: l.description.clone(),
                qty_ordered: l.ordered_qty,
                qty_shipped: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.net_unit_price,
                requested_date: l.promised_date,
                wbs_id: l.wbs_id.clone(),
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            })
            .collect();

        SalesOrder::create(
            spec.id,
            CompanyCode::new(spec.company),
            PlantId::new(spec.plant),
            CustomerId::new(spec.customer),
            None,
            Some(spec.customer_po.to_string()),
            spec.currency,
            spec.currency,
            Decimal::ONE,
            order_date,
            spec.requested_date,
            spec.lines,
            None,
            actor,
            store,
            V2_SEED_WRITER,
        )
        .with_context(|| format!("create live SalesOrder {}", spec.id))?;

        let master_rec = SalesOrderRecord {
            id: spec.id.to_string(),
            company: CompanyCode::new(spec.company),
            plant_id: PlantId::new(spec.plant),
            customer_id: CustomerId::new(spec.customer),
            customer_po: Some(spec.customer_po.to_string()),
            order_date,
            requested_date: Some(spec.requested_date),
            currency: spec.currency,
            payment_terms_days: 30,
            bill_to: None,
            ship_to: None,
            status: MasterSalesOrderStatus::Confirmed,
            lines: master_lines,
            delivery_block: None,
            billing_block: None,
            credit_status: None,
            partners: None,
            notes: Vec::new(),
        };
        db.with_writer_tx(|tx| MasterStore::create(tx, &master_rec).map(|_| ()))
            .with_context(|| format!("persist MasterStore SalesOrderRecord {}", spec.id))?;
    }

    Ok(count)
}

fn seed_open_work_orders(
    db: &TenantDb,
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<usize> {
    let cal_us = BusinessCalendar::standard_mon_fri("US-01");
    let cal_de = BusinessCalendar::standard_mon_fri("DE-01");
    let cal_mx = BusinessCalendar::standard_mon_fri("MX-01");
    let mut ops = OpsEngine::new(V2_SEED_WRITER);

    for wc in [
        WorkCenter::new("WC-US-FAB", PlantId::new("US-01"), "Omaha Drum & Bracket Weld Cell", WorkCenterKind::Cnc, 480, dec("78.00"), dec("45.00"), cal_us.clone()).with_currency(Currency::USD),
        WorkCenter::new("WC-US-ASM", PlantId::new("US-01"), "Omaha Heavy Motorized Reel Assembly", WorkCenterKind::Assembly, 480, dec("72.00"), dec("30.00"), cal_us.clone()).with_currency(Currency::USD),
        WorkCenter::new("WC-US-TEST", PlantId::new("US-01"), "Omaha ATEX Hi-Pot & Torque Test Bench", WorkCenterKind::TestBench, 480, dec("85.00"), dec("40.00"), cal_us).with_currency(Currency::USD),
        WorkCenter::new("WC-DE-CNC", PlantId::new("DE-01"), "Weil am Rhein Copper Rail Extrusion & CNC", WorkCenterKind::Cnc, 480, dec("82.00"), dec("55.00"), cal_de.clone()).with_currency(Currency::EUR),
        WorkCenter::new("WC-DE-ASM", PlantId::new("DE-01"), "Weil am Rhein Slip-Ring Cleanroom Assembly", WorkCenterKind::Assembly, 480, dec("76.00"), dec("35.00"), cal_de).with_currency(Currency::EUR),
        WorkCenter::new("WC-MX-HARN", PlantId::new("MX-01"), "Monterrey Festoon Harness Cut & Crimp", WorkCenterKind::Wiring, 480, dec("420.00"), dec("180.00"), cal_mx.clone()).with_currency(Currency::MXN),
        WorkCenter::new("WC-MX-ASM", PlantId::new("MX-01"), "Monterrey Festoon Trolley Final Assembly", WorkCenterKind::Assembly, 480, dec("460.00"), dec("210.00"), cal_mx).with_currency(Currency::MXN),
    ] {
        ops.register_work_center(wc)?;
    }

    for rt in build_master_routings() {
        let operations = rt
            .ops
            .into_iter()
            .map(|op| RoutingOperation {
                seq: op.op_seq,
                work_center_id: WorkCenterId::new(op.work_center_id),
                description: op.name,
                setup_minutes: op.setup_minutes,
                run_minutes_per_unit: op.run_minutes_per_unit,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            })
            .collect();
        ops.register_routing(Routing {
            id: RoutingId::new(rt.id),
            part_id: rt.item_id,
            revision: rt.revision,
            plant: rt.plant_id,
            operations,
        })?;
    }

    let make_res = |part: &str, qty: &str, unit: Unit, cost: &str| ComponentReservation {
        part_id: PartId::new(part),
        required_qty: Qty::new(dec(qty), unit),
        issued_qty: Decimal::ZERO,
        unit_standard_cost: dec(cost),
        storage_location: StorageLocation::new("RAW1"),
        backflush: false,
    };

    let specs = vec![
        (
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-VT-US-2026-01"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("VT-MCR-600-ATEX"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(dec("4"), Unit::Ea),
                routing_id: RoutingId::new("RTG-US-MCR600"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("3800.00")),
                planned_start: as_of,
                planned_due: as_of + Duration::days(10),
                git_commit: None,
                reservations: vec![
                    make_res("VT-MOTOR-IEC100", "4", Unit::Ea, "1180.00"),
                    make_res("VT-DRUM-600", "4", Unit::Ea, "490.00"),
                    make_res("VT-SLIPRING-8P", "4", Unit::Ea, "520.00"),
                    make_res("VT-CABLE-400V", "240", Unit::M, "19.50"),
                ],
            },
            "BOM-US-MCR600",
            Some("SO-VT-US-2026-01".to_string()),
        ),
        (
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-VT-DE-2026-01"),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("DE-01"),
                part_id: PartId::new("VT-SLIPRING-8P"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(dec("8"), Unit::Ea),
                routing_id: RoutingId::new("RTG-DE-SLIPRING"),
                wbs_id: None,
                currency: Currency::EUR,
                functional_currency: Currency::EUR,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("480.00")),
                planned_start: as_of,
                planned_due: as_of + Duration::days(8),
                git_commit: None,
                reservations: vec![
                    make_res("VT-CU-BUSBAR", "32", Unit::M, "35.00"),
                    make_res("VT-BRUSH-V4", "64", Unit::Ea, "21.50"),
                ],
            },
            "BOM-DE-SLIPRING",
            None,
        ),
        (
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-VT-MX-2026-01"),
                company: CompanyCode::new("MX01"),
                plant: PlantId::new("MX-01"),
                part_id: PartId::new("VT-FESTOON-TROLLEY"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(dec("10"), Unit::Ea),
                routing_id: RoutingId::new("RTG-MX-TROLLEY"),
                wbs_id: None,
                currency: Currency::MXN,
                functional_currency: Currency::MXN,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("4500.00")),
                planned_start: as_of,
                planned_due: as_of + Duration::days(9),
                git_commit: None,
                reservations: vec![make_res("VT-CABLE-400V", "120", Unit::M, "340.00")],
            },
            "BOM-MX-TROLLEY",
            Some("SO-VT-MX-2026-01".to_string()),
        ),
    ];

    let count = specs.len();
    for (input, bom_id, sales_order_id) in specs {
        let wo_id = input.id.clone();
        let master_rec = WorkOrderRecord {
            id: input.id.as_str().to_string(),
            company: input.company.clone(),
            plant_id: input.plant.clone(),
            item_id: input.part_id.clone(),
            revision: input.revision.clone(),
            qty_ordered: input.planned_qty.value,
            qty_completed: Decimal::ZERO,
            qty_scrapped: Decimal::ZERO,
            qty_remake: Decimal::ZERO,
            sales_order_id,
            wbs_id: input.wbs_id.clone(),
            bom_id: Some(bom_id.to_string()),
            routing_id: Some(input.routing_id.as_str().to_string()),
            start_date: input.planned_start,
            due_date: input.planned_due,
            status: MasterWorkOrderStatus::Released,
            cad_commit: None,
            quoted_total: None,
            actual_material_cost: Decimal::ZERO,
            actual_labor_cost: Decimal::ZERO,
            actual_overhead_cost: Decimal::ZERO,
            actual_outside_cost: Decimal::ZERO,
            actual_scrap_cost: Decimal::ZERO,
            priority: "normal".to_string(),
            is_rush: false,
            components: Vec::new(),
        };

        ops.create_work_order(store, actor, input)
            .with_context(|| format!("create WorkOrder {wo_id}"))?;
        ops.release_work_order(store, actor, &wo_id, as_of)
            .with_context(|| format!("release WorkOrder {wo_id}"))?;

        db.with_writer_tx(|tx| MasterStore::create(tx, &master_rec).map(|_| ()))
            .with_context(|| format!("persist MasterStore WorkOrderRecord {wo_id}"))?;
    }

    Ok(count)
}

fn seed_pm_and_breakdown(
    store: &dyn EventStore,
    actor: &Actor,
    as_of: NaiveDate,
) -> Result<(usize, String)> {
    let mut pm_us = MaintenanceRegistry::new("US-01", V2_SEED_WRITER)
        .with_default_currency(Currency::USD);
    pm_us.set_spare_unit_cost("VT-BRUSH-V4", dec("23.50"));
    pm_us.set_spare_unit_cost("VT-CABLE-400V", dec("19.50"));

    let mut pm_de = MaintenanceRegistry::new("DE-01", V2_SEED_WRITER)
        .with_default_currency(Currency::EUR);
    pm_de.set_spare_unit_cost("VT-BRUSH-V4", dec("21.50"));

    let eq_cnc = Equipment::new(
        "EQ-CNC-US01",
        "US01",
        "US-01",
        "WC-US-FAB",
        "Mazak Integrex i-400S 5-Axis Drum & Bracket CNC Cell",
        EquipmentCategory::CncMill,
        "MZK-I400S-2023-0881",
        "Yamazaki Mazak Corp.",
        as_of - Duration::days(900),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("460.0"), 1850);
    pm_us
        .register_equipment(store, actor, eq_cnc)
        .context("register EQ-CNC-US01")?;

    let eq_print = Equipment::new(
        "EQ-PRINT-H2C-01",
        "US01",
        "US-01",
        "WC-US-ASM",
        "Bambu Lab H2C Dual-Extruder Industrial Fixture Printer",
        EquipmentCategory::Printer3d,
        "BBL-H2C-2025-0412",
        "Bambu Lab",
        as_of - Duration::days(300),
        EquipmentCriticality::Standard,
    )
    .with_initial_meters(dec("210.0"), 420)
    .with_capacity_share(dec("0.25"));
    pm_us
        .register_equipment(store, actor, eq_print)
        .context("register EQ-PRINT-H2C-01")?;

    let eq_wind = Equipment::new(
        "EQ-WIND-DE01",
        "DE01",
        "DE-01",
        "WC-DE-CNC",
        "Aumann Precision Slip-Ring & Copper Coil Winder",
        EquipmentCategory::WindingMachine,
        "AUM-SRW-2022-0194",
        "Aumann AG",
        as_of - Duration::days(1100),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("880.0"), 9400);
    pm_de
        .register_equipment(store, actor, eq_wind)
        .context("register EQ-WIND-DE01")?;

    // Persist an active unplanned breakdown (`pm.breakdown_reported`) directly into `TenantDb`
    // so both `proj_pm_outages` and `bomcad_mrp::hydrate_scenario_from_store` block `WC-US-FAB`.
    let breakdown = pm_us
        .report_breakdown(
            store,
            actor,
            ReportBreakdownInput {
                order_id: Some(MaintenanceOrderId::new(VOLTTRACK_V2_BREAKDOWN_ORDER_ID)),
                equipment_id: EquipmentId::new("EQ-CNC-US01"),
                reported_date: as_of,
                estimated_repair_end: as_of + Duration::days(4),
                estimated_downtime_minutes: 1920,
                failure_mode: "5-axis headstock spindle bearing seizure".into(),
                description:
                    "Unplanned spindle bearing seizure on Mazak Integrex i-400S blocking WC-US-FAB"
                        .into(),
                technician_cost_center: CostCenter::new("CC-US-MAINT"),
                currency: Currency::USD,
                spare_reservations: vec![SparePartReservation::new(
                    "VT-BRUSH-V4",
                    dec("2"),
                    dec("23.50"),
                    "RAW1",
                )],
                waiting_for_parts: false,
            },
        )
        .context("report active PM breakdown outage on EQ-CNC-US01")?;

    Ok((3, breakdown.order.order_id.as_str().to_string()))
}

// ============================================================================
// Verification & Hydration Helpers
// ============================================================================

fn compute_and_verify_stock_by_plant(
    db: &TenantDb,
) -> Result<BTreeMap<String, PlantStockBucketTotals>> {
    let mut out = BTreeMap::new();
    for (co_str, plant_str, ccy) in [
        ("US01", "US-01", Currency::USD),
        ("DE01", "DE-01", Currency::EUR),
        ("MX01", "MX-01", Currency::MXN),
    ] {
        let co = CompanyCode::new(co_str);
        let plant = PlantId::new(plant_str);
        let ledger = StockLedger::project(db, &co)
            .with_context(|| format!("project StockLedger for {co_str}"))?;
        let recon = ledger.reconcile();
        ensure!(
            recon.is_reconciled && recon.difference == Decimal::ZERO,
            "StockLedger GL variance for {co_str} must be 0.00, got {}",
            recon.difference
        );

        let mut unrestricted_positions = 0usize;
        let mut unrestricted_qty_total = Decimal::ZERO;
        let mut unrestricted_value_total = Decimal::ZERO;
        let mut q_stock_positions = 0usize;
        let mut q_stock_qty_total = Decimal::ZERO;
        let mut q_stock_value_total = Decimal::ZERO;

        for pos in ledger.positions() {
            if pos.key.plant != plant || pos.on_hand <= Decimal::ZERO {
                continue;
            }
            match &pos.key.bucket {
                StockBucket::Unrestricted => {
                    unrestricted_positions += 1;
                    unrestricted_qty_total += pos.on_hand;
                    unrestricted_value_total += pos.total_value();
                }
                StockBucket::ProjectQStock(_) => {
                    q_stock_positions += 1;
                    q_stock_qty_total += pos.on_hand;
                    q_stock_value_total += pos.total_value();
                }
                _ => {}
            }
        }

        ensure!(
            unrestricted_positions > 0 && q_stock_positions > 0,
            "plant {plant_str} must carry both Unrestricted and ProjectQStock positions"
        );

        out.insert(
            plant_str.to_string(),
            PlantStockBucketTotals {
                company: co,
                plant,
                currency: ccy,
                unrestricted_positions,
                unrestricted_qty_total,
                unrestricted_value_total: unrestricted_value_total.round_dp(2),
                q_stock_positions,
                q_stock_qty_total,
                q_stock_value_total: q_stock_value_total.round_dp(2),
                gl_reconciled: recon.is_reconciled,
                gl_variance: recon.difference,
            },
        );
    }
    Ok(out)
}

fn contains_frozen_state_json(dir: &Path) -> Result<bool> {
    if !dir.exists() {
        return Ok(false);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for entry in fs::read_dir(&cur).with_context(|| format!("read_dir {}", cur.display()))? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && matches!(name, "erp_state.json" | "phase2_state.json")
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn list_all_master_tenant<T: MasterEntity>(db: &TenantDb) -> Result<Vec<T>> {
    let out = db.with_reader(|conn| {
        let mut items = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: None,
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            items.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(items)
    })?;
    Ok(out)
}

fn map_master_mrp_type(mt: MasterMrpType, settings: &PlantMrpSettings) -> MrpType {
    match mt {
        MasterMrpType::PD => MrpType::Pd,
        MasterMrpType::VB => MrpType::VbReorderPoint {
            reorder_point: settings.safety_stock.max(Decimal::ZERO),
        },
        MasterMrpType::ND => MrpType::NdNoPlanning,
    }
}

fn map_master_strategy(st: MasterPlanningStrategy) -> PlanningStrategy {
    match st {
        MasterPlanningStrategy::MakeToStock10 => PlanningStrategy::Mts10,
        MasterPlanningStrategy::MakeToOrder20 => PlanningStrategy::Mto20,
        MasterPlanningStrategy::PlanningWithFinalAssembly40 => {
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days: 10,
                forward_days: 10,
            }
        }
    }
}

fn map_master_lot_sizing(settings: &PlantMrpSettings) -> LotSizingRule {
    match settings.lot_sizing {
        MrpLotSizing::EX => LotSizingRule::LotForLot,
        MrpLotSizing::FX => {
            let qty = settings.fixed_lot_size.unwrap_or(Decimal::ONE);
            if qty > Decimal::ZERO {
                LotSizingRule::FixedOrderQty(qty)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::PK => {
            let mult = settings
                .rounding_value
                .or(settings.fixed_lot_size)
                .unwrap_or(Decimal::ONE);
            if mult > Decimal::ZERO {
                LotSizingRule::PackMultiple(mult)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::WB => LotSizingRule::PeriodOfSupply(5),
        MrpLotSizing::MB => LotSizingRule::PeriodOfSupply(20),
        MrpLotSizing::HB => {
            if let Some(max_lot) = settings.max_lot_size.filter(|v| *v > Decimal::ZERO) {
                LotSizingRule::FixedOrderQty(max_lot)
            } else {
                LotSizingRule::LotForLot
            }
        }
    }
}

fn build_mrp_part_v2(
    item: &ItemRecord,
    plant: &PlantId,
    settings: &PlantMrpSettings,
    has_bom_in_plant: bool,
) -> MrpPartV2 {
    let make_or_buy = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => {
            if let Some(ref src) = settings.source_plant {
                MakeOrBuyV2::Transfer {
                    source_plant: src.clone(),
                    transit_days: settings.lead_time_days,
                }
            } else {
                MakeOrBuyV2::Buy
            }
        }
        SpecialProcurement::Subcontract30 => MakeOrBuyV2::Buy,
        SpecialProcurement::Phantom50 => MakeOrBuyV2::Make,
        SpecialProcurement::None => match item.kind {
            ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuyV2::Make,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory => {
                if has_bom_in_plant {
                    MakeOrBuyV2::Make
                } else {
                    MakeOrBuyV2::Buy
                }
            }
        },
    };

    let mut part = MrpPartV2::new(
        item.id.clone(),
        plant.clone(),
        make_or_buy,
        settings.lead_time_days,
        item.standard_unit_cost_6dp,
    );
    part.safety_stock = settings.safety_stock;
    part.lot_sizing = map_master_lot_sizing(settings);
    part.mrp_type = map_master_mrp_type(settings.mrp_type, settings);
    part.mrp_controller = (!settings.mrp_controller.trim().is_empty())
        .then(|| settings.mrp_controller.trim().to_string());
    part.planning_strategy = map_master_strategy(settings.planning_strategy);
    part.min_lot_size = settings.min_lot_size;
    part.max_lot_size = settings.max_lot_size;
    part.safety_time_days = i64::from(settings.safety_time_days);
    part.gr_processing_days = i64::from(settings.gr_processing_days);
    part.planning_time_fence_days = i64::from(settings.planning_time_fence_days);
    part.assembly_scrap_pct = if settings.assembly_scrap_pct > Decimal::ONE {
        settings.assembly_scrap_pct / Decimal::from(100)
    } else {
        settings.assembly_scrap_pct.max(Decimal::ZERO)
    };
    part.is_phantom = matches!(item.kind, ItemKind::Phantom)
        || matches!(settings.special_procurement, SpecialProcurement::Phantom50);
    part.subcontract_vendor =
        if matches!(settings.special_procurement, SpecialProcurement::Subcontract30) {
            settings
                .preferred_vendor_id
                .as_ref()
                .map(|v| v.as_str().to_string())
                .or_else(|| Some("SUBCONTRACT".to_string()))
        } else {
            None
        };
    part.discontinuation_date = settings.discontinuation_date;
    part.followup_part = settings.followup_item_id.clone();
    part
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bomcad_mrp::{
        Md04ElementKind, PlannedOrderKind, build_md07_cockpit, run_fast_multiplant_mrp_v2,
        run_mrp_v2, schedule_finite_capacity,
    };
    use bomcad_wire::{LiveODataProvider, TenantDbODataProvider};

    use super::*;

    #[test]
    fn seed_volttrack_v2_tenant_hydrates_mrp_v2_and_odata_with_zero_frozen_json() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let as_of = NaiveDate::from_ymd_opt(2026, 6, 8).expect("valid anchor date");
        let cfg = VoltTrackV2SeedConfig::new(tmp.path())
            .with_tenant_slug("volttrack")
            .with_as_of(as_of);

        let summary = seed_volttrack_v2_tenant(&cfg).expect("seed_volttrack_v2_tenant");

        // 1. Verify isolated `<root>/tenants/<slug>/workspace.sqlite` WAL vault & ZERO frozen JSON!
        let expected_db = tmp
            .path()
            .canonicalize()
            .expect("canon tmp")
            .join("tenants")
            .join("volttrack")
            .join("workspace.sqlite");
        assert_eq!(summary.db_path.as_deref(), Some(expected_db.as_path()));
        assert!(expected_db.is_file(), "workspace.sqlite must exist on disk");
        assert!(summary.zero_frozen_erp_state_json);
        assert!(
            !tmp.path().join("state").exists(),
            "legacy state/ directory must not be created"
        );
        assert!(
            !contains_frozen_state_json(tmp.path()).expect("scan tmp"),
            "no erp_state.json or phase2_state.json may exist anywhere under tenant root"
        );

        // 2. Verify O(1) health_stats and entity counts.
        assert_eq!(summary.tenant_slug, "volttrack");
        assert_eq!(summary.business_profile, "enterprise_mfg");
        assert!(summary.health_stats.wal_mode);
        assert_eq!(
            summary.health_stats.tenant_slug.as_deref(),
            Some("volttrack")
        );
        assert_eq!(
            summary.health_stats.business_profile.as_deref(),
            Some("enterprise_mfg")
        );
        assert_eq!(
            summary.health_stats.companies,
            vec![
                CompanyCode::new("DE01"),
                CompanyCode::new("MX01"),
                CompanyCode::new("US01"),
            ]
        );
        assert!(summary.health_stats.event_count > 50);
        assert_eq!(summary.health_stats.event_count, summary.health_stats.last_seq);

        assert_eq!(summary.counts.companies, 3);
        assert_eq!(summary.counts.plants, 3);
        assert!(
            summary.counts.coa_accounts >= 120,
            "enterprise_mfg COA seeded across all 3 companies"
        );
        assert_eq!(summary.counts.work_centers, 7);
        assert_eq!(summary.counts.routings, 6);
        assert_eq!(summary.counts.boms, 6);
        assert_eq!(summary.counts.parts, 16);
        assert_eq!(summary.counts.vendors, 6);
        assert_eq!(summary.counts.customers, 7);
        assert_eq!(summary.counts.pirs, 10);
        assert_eq!(summary.counts.stock_receipts, 24);
        assert_eq!(summary.counts.open_purchase_orders, 4);
        assert_eq!(summary.counts.open_sales_orders, 4);
        assert_eq!(summary.counts.open_work_orders, 3);
        assert_eq!(summary.counts.pm_equipment, 3);
        assert_eq!(summary.counts.active_pm_outages, 1);
        assert_eq!(
            summary.active_breakdown_order_id,
            VOLTTRACK_V2_BREAKDOWN_ORDER_ID
        );

        // 3. Verify strict per-plant unrestricted vs ProjectQStock totals and 0.00 GL variance.
        assert_eq!(summary.stock_by_plant.len(), 3);
        for plant_key in ["US-01", "DE-01", "MX-01"] {
            let pt = summary
                .stock_by_plant
                .get(plant_key)
                .unwrap_or_else(|| panic!("missing plant summary for {plant_key}"));
            assert!(pt.gl_reconciled, "{plant_key} must reconcile with 0.00 GL variance");
            assert_eq!(pt.gl_variance, Decimal::ZERO);
            assert!(pt.unrestricted_positions > 0);
            assert!(pt.q_stock_positions > 0);
            assert!(pt.unrestricted_qty_total > Decimal::ZERO);
            assert!(pt.q_stock_qty_total > Decimal::ZERO);
        }

        // 4. Re-open the tenant cold from disk via TenantRegistry (zero in-memory state!).
        let reopened_registry = TenantRegistry::open(tmp.path()).expect("reopen TenantRegistry");
        let db: Arc<TenantDb> = reopened_registry
            .open_tenant("volttrack")
            .expect("reopen volttrack tenant vault");

        // Verify live StockLedger strict plant + ProjectQStock bucket isolation per company.
        let us_ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("US01"))
            .expect("project US01 StockLedger");
        let us_cable = us_ledger.summary_filtered(
            &PartId::new("VT-CABLE-400V"),
            Some(&PlantId::new("US-01")),
            None,
        );
        assert_eq!(us_cable.unrestricted, dec("560"));
        assert_eq!(us_cable.q_stock, dec("120"));
        assert_eq!(
            us_cable.available,
            dec("560"),
            "US-01 available VT-CABLE-400V must strictly exclude 120 ProjectQStock!"
        );

        let de_ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("DE01"))
            .expect("project DE01 StockLedger");
        let de_brush = de_ledger.summary_filtered(
            &PartId::new("VT-BRUSH-V4"),
            Some(&PlantId::new("DE-01")),
            None,
        );
        assert_eq!(de_brush.unrestricted, dec("88"));
        assert_eq!(de_brush.q_stock, dec("30"));
        assert_eq!(
            de_brush.available,
            dec("88"),
            "DE-01 available VT-BRUSH-V4 must strictly exclude 30 ProjectQStock and US-01's 70!"
        );

        let mx_ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("MX01"))
            .expect("project MX01 StockLedger");
        let mx_cable = mx_ledger.summary_filtered(
            &PartId::new("VT-CABLE-400V"),
            Some(&PlantId::new("MX-01")),
            None,
        );
        assert_eq!(mx_cable.unrestricted, dec("180"));
        assert_eq!(mx_cable.q_stock, dec("60"));
        assert_eq!(
            mx_cable.available,
            dec("180"),
            "MX-01 available VT-CABLE-400V must strictly exclude 60 ProjectQStock!"
        );

        // 5. Hydrate live into `bomcad_mrp::run_mrp_v2` + `run_fast_multiplant_mrp_v2` + APS!
        let hydrated = hydrate_volttrack_v2_mrp(db.as_ref(), as_of)
            .expect("hydrate_volttrack_v2_mrp");
        assert_eq!(hydrated.excluded_q_stock_positions, 4);
        assert_eq!(
            hydrated.pm_outages.len(),
            1,
            "persistent pm.breakdown_reported outage must hydrate into APS"
        );
        assert_eq!(
            hydrated.pm_outages[0].order_id,
            VOLTTRACK_V2_BREAKDOWN_ORDER_ID
        );
        assert_eq!(hydrated.pm_outages[0].work_center_id.as_str(), "WC-US-FAB");
        assert!(hydrated.pm_outages[0].is_breakdown);

        let mrp_out = run_mrp_v2(&hydrated.mrp_v2).expect("run_mrp_v2 on live VoltTrack v2 tenant");
        let fast_out = run_fast_multiplant_mrp_v2(&hydrated.mrp_v2)
            .expect("run_fast_multiplant_mrp_v2 parity");
        assert_eq!(
            fast_out.planned_orders, mrp_out.planned_orders,
            "run_fast_multiplant_mrp_v2 must match run_mrp_v2 100%"
        );

        // Verify strict plant & Q-stock isolation inside live MD04 Stock/Requirements Lists!
        let us_cable_md04 = mrp_out
            .md04_by_key
            .get(&PlantPartKey::unrestricted("VT-CABLE-400V", "US-01"))
            .expect("US-01 VT-CABLE-400V MD04");
        assert_eq!(us_cable_md04.rows[0].kind, Md04ElementKind::Stock);
        assert_eq!(
            us_cable_md04.rows[0].available_qty,
            dec("560"),
            "US-01 MD04 opening stock must be strictly 560 (never 680 with Q-stock or 940 pooled)"
        );

        let de_brush_md04 = mrp_out
            .md04_by_key
            .get(&PlantPartKey::unrestricted("VT-BRUSH-V4", "DE-01"))
            .expect("DE-01 VT-BRUSH-V4 MD04");
        assert_eq!(de_brush_md04.rows[0].kind, Md04ElementKind::Stock);
        assert_eq!(
            de_brush_md04.rows[0].available_qty,
            dec("88"),
            "DE-01 MD04 opening stock must be strictly 88 (never 118 with Q-stock or 158 pooled)"
        );

        let mx_cable_md04 = mrp_out
            .md04_by_key
            .get(&PlantPartKey::unrestricted("VT-CABLE-400V", "MX-01"))
            .expect("MX-01 VT-CABLE-400V MD04");
        assert_eq!(mx_cable_md04.rows[0].kind, Md04ElementKind::Stock);
        assert_eq!(mx_cable_md04.rows[0].available_qty, dec("180"));

        // Verify WBS-isolated ProjectQStock shows up ONLY in the WBS segment MD04!
        let wbs_brk_md04 = mrp_out
            .md04_by_key
            .get(&PlantPartKey::project_wbs(
                "VT-CRANE-BRACKET",
                "US-01",
                "WBS-CRANE-2026",
            ))
            .expect("WBS-CRANE-2026 VT-CRANE-BRACKET MD04");
        assert_eq!(wbs_brk_md04.rows[0].kind, Md04ElementKind::Stock);
        assert_eq!(
            wbs_brk_md04.rows[0].available_qty,
            dec("8"),
            "WBS-CRANE-2026 segment must see its isolated 8 ProjectQStock"
        );

        // Verify SOBSL=40 cross-plant STO transfer planned order from DE-01 -> US-01!
        let sto_orders: Vec<_> = mrp_out
            .planned_orders
            .iter()
            .filter(|o| {
                o.part_id.as_str() == "VT-SLIPRING-8P"
                    && o.plant.as_str() == "US-01"
                    && matches!(
                        &o.kind,
                        PlannedOrderKind::Transfer { source_plant } if source_plant.as_str() == "DE-01"
                    )
            })
            .collect();
        assert!(
            !sto_orders.is_empty(),
            "US-01 demand for VT-MCR-600-ATEX/800-ATEX must generate SOBSL=40 STO transfer from DE-01"
        );

        // Verify MD07 collective cockpit spans all 3 plants & APS schedule runs with live PM outage!
        let cockpit = build_md07_cockpit(&mrp_out, None, None);
        assert!(cockpit.rows.iter().any(|r| r.plant_id.as_str() == "US-01"));
        assert!(cockpit.rows.iter().any(|r| r.plant_id.as_str() == "DE-01"));
        assert!(cockpit.rows.iter().any(|r| r.plant_id.as_str() == "MX-01"));

        let aps_schedule = schedule_finite_capacity(
            as_of,
            &hydrated.aps_config,
            &mrp_out.planned_orders,
            &mrp_out.pegging_links,
        )
        .expect("schedule_finite_capacity with hydrated PM breakdown outage");
        assert!(
            !aps_schedule.operations.is_empty(),
            "APS finite-capacity schedule must schedule live Make orders"
        );

        // 6. Hydrate live into `bomcad_wire::TenantDbODataProvider` (tenant-wide & company-scoped)!
        let odata_all = TenantDbODataProvider::new(Arc::clone(&db)).expect("TenantDbODataProvider");
        let products = odata_all.list_products().expect("OData A_Product");
        assert_eq!(products.len(), 16);
        let cable_prod = products
            .iter()
            .find(|p| p.product == "VT-CABLE-400V")
            .expect("VT-CABLE-400V in OData A_Product");
        assert_eq!(
            cable_prod.to_plant.len(),
            3,
            "VT-CABLE-400V must expose all 3 plant views (US-01, DE-01, MX-01)"
        );
        let slipring_prod = products
            .iter()
            .find(|p| p.product == "VT-SLIPRING-8P")
            .expect("VT-SLIPRING-8P in OData A_Product");
        assert!(
            slipring_prod
                .to_plant
                .iter()
                .any(|pl| pl.plant == "US-01" && pl.special_procurement_type == "40"),
            "VT-SLIPRING-8P US-01 OData plant view must report SOBSL=40"
        );

        let boms = odata_all.list_boms().expect("OData MaterialBOM");
        assert_eq!(boms.len(), 6);

        let pos = odata_all.list_purchase_orders().expect("OData PurchaseOrder");
        assert_eq!(pos.len(), 4);
        assert!(pos.iter().any(|po| po.purchase_order == "PO-VT-US-2026-01"));
        assert!(pos.iter().any(|po| po.purchase_order == "PO-VT-DE-2026-01"));
        assert!(pos.iter().any(|po| po.purchase_order == "PO-VT-MX-2026-01"));

        let sos = odata_all.list_sales_orders().expect("OData A_SalesOrder");
        assert_eq!(sos.len(), 4);
        assert!(sos.iter().any(|so| so.sales_order == "SO-VT-US-2026-01"));
        assert!(sos.iter().any(|so| so.sales_order == "SO-VT-US-ETO-01"));
        assert!(sos.iter().any(|so| so.sales_order == "SO-VT-DE-2026-01"));
        assert!(sos.iter().any(|so| so.sales_order == "SO-VT-MX-2026-01"));

        let mdocs = odata_all
            .list_material_documents()
            .expect("OData A_MaterialDocumentHeader");
        assert_eq!(
            mdocs.len(),
            24,
            "all 24 MIGO 101 opening stock receipts must be visible live in OData"
        );

        // Verify company-scoped OData isolation (`US01` only sees US01 POs/SOs).
        let odata_us = TenantDbODataProvider::new(Arc::clone(&db))
            .expect("scoped US01 OData provider")
            .with_company("US01")
            .with_default_plant("US-01");
        assert_eq!(odata_us.list_purchase_orders().expect("US01 POs").len(), 2);
        assert_eq!(odata_us.list_sales_orders().expect("US01 SOs").len(), 2);

        // 7. Verify CQRS `rebuild_projections()` exact parity on the live seeded vault.
        let before_outages = db
            .query_pm_outages(&CompanyCode::new("US01"), Some("US-01"), true)
            .expect("pm outages before rebuild");
        let before_stock_us = db
            .query_stock_positions(&CompanyCode::new("US01"), Some("US-01"), None)
            .expect("US-01 stock positions before rebuild");
        let replayed = db.rebuild_projections().expect("rebuild_projections");
        assert_eq!(replayed, summary.health_stats.event_count);
        let after_outages = db
            .query_pm_outages(&CompanyCode::new("US01"), Some("US-01"), true)
            .expect("pm outages after rebuild");
        let after_stock_us = db
            .query_stock_positions(&CompanyCode::new("US01"), Some("US-01"), None)
            .expect("US-01 stock positions after rebuild");
        assert_eq!(before_outages, after_outages);
        assert_eq!(before_stock_us, after_stock_us);
    }

    #[test]
    fn seed_volttrack_v2_into_in_memory_db_supports_default_today_anchor() {
        let db = TenantDb::open_in_memory().expect("open in-memory TenantDb");
        let today = Utc::now().date_naive();
        let summary =
            seed_volttrack_v2_into_db(&db, "volttrack-mem", today).expect("seed in-memory");
        assert_eq!(summary.tenant_slug, "volttrack-mem");
        assert!(summary.zero_frozen_erp_state_json);
        assert_eq!(summary.counts.companies, 3);
        assert_eq!(summary.counts.plants, 3);
        assert_eq!(summary.counts.active_pm_outages, 1);

        let hydrated = hydrate_volttrack_v2_mrp(&db, today).expect("hydrate today");
        assert_eq!(hydrated.pm_outages.len(), 1);
        let mrp = run_mrp_v2(&hydrated.mrp_v2).expect("run_mrp_v2 today");
        assert!(!mrp.planned_orders.is_empty());
    }
}

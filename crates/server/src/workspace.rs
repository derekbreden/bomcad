use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use bomcad_ecm::{BlastRadiusReport, Eco};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, Currency, EventFilter, EventStore,
    FxRate, FxTable, Money, PartId, PlantId, PlantProfile, Unit,
};
use bomcad_eto::EtoProject;
use bomcad_field::{InstalledAsset, SpareCatalog, SpareCatalogPrice, SupersessionMap};
use bomcad_ledger::StockLedger;
use bomcad_mrp::{ApsConfig, MrpInput};
use bomcad_ops::{Routing, WorkCenter, WorkOrder};
use bomcad_procure::{PurchaseOrder, Vendor};
use bomcad_quality::{InspectionRecord, Ncr};
use bomcad_sales::{GlobalAtpNetwork, PlantInventorySnapshot, SalesOrder, TransferLane};
use bomcad_sap_bridge::ShadowAuditResult;
use chrono::NaiveDate;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Fallback placeholder when neither an explicit `--hsm-path` nor `BOMCAD_HSM_ROOT` is configured.
pub const DEFAULT_HSM_PATH: &str = "";

/// Pair of before/after 3D `.mesh` filenames associated with an ECO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoMeshPair {
    #[serde(default)]
    pub before_mesh: String,
    #[serde(default)]
    pub after_mesh: String,
}

/// Statutory compliance artifact summary tracked in `state/erp_state.json` and/or discovered
/// under `<workspace>/compliance/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub jurisdiction: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub invoice_id: String,
    #[serde(default)]
    pub company: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_uuid: Option<String>,
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub validator: String,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub summary: String,
}

/// Fiscal-year rollup summary persisted by `volttrack-sim` into `state/erp_state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiscalYearSummary {
    #[serde(default)]
    pub months_closed: u32,
    #[serde(default)]
    pub total_events: u64,
    #[serde(default = "default_usd")]
    pub consolidation_currency: String,
    #[serde(default)]
    pub consolidation_balanced: bool,
    #[serde(default)]
    pub intercompany_eliminations_count: usize,
    #[serde(default)]
    pub compliance_passed: usize,
    #[serde(default)]
    pub compliance_total: usize,
    #[serde(default)]
    pub sap_anomalies_detected: usize,
    #[serde(default)]
    pub cpq_verified_quotes: usize,
    #[serde(default)]
    pub cpq_blocked_clashes: usize,
}

fn default_usd() -> String {
    "USD".to_string()
}

fn default_schema_version() -> u32 {
    1
}

fn default_fiscal_year() -> i32 {
    2026
}

/// Wrapper around `Vec<FxRate>` that deserializes flexibly from ANY JSON encoding of `FxTable`
/// (array of `FxRate`, `{ "rates": [...] }`, `{ "rates": { ... } }`, `{ "<key>": FxRate }`, or `{}`)
/// and always serializes cleanly without hitting `serde_json` tuple-key restrictions.
#[derive(Debug, Clone, Default)]
pub struct FxRateList(pub Vec<FxRate>);

impl FxRateList {
    pub fn to_fx_table(&self) -> FxTable {
        let mut table = FxTable::new();
        for rate in &self.0 {
            let _ = table.insert(rate.clone());
        }
        table
    }

    pub fn from_rates(rates: Vec<FxRate>) -> Self {
        Self(rates)
    }
}

impl Serialize for FxRateList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FxRateList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        Ok(Self(extract_fx_rates(&val)))
    }
}

fn extract_fx_rates(val: &serde_json::Value) -> Vec<FxRate> {
    let mut out = Vec::new();
    match val {
        serde_json::Value::Array(items) => {
            for item in items {
                if let Ok(r) = serde_json::from_value::<FxRate>(item.clone()) {
                    out.push(r);
                }
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(rates) = map.get("rates") {
                return extract_fx_rates(rates);
            }
            for v in map.values() {
                if let Ok(r) = serde_json::from_value::<FxRate>(v.clone()) {
                    out.push(r);
                }
            }
        }
        _ => {}
    }
    out
}

/// Canonical `state/erp_state.json` schema shared between `volttrack-sim` and `bomcad-server`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErpStateSnapshot {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default = "default_fiscal_year")]
    pub fiscal_year: i32,
    #[serde(default)]
    pub companies: Vec<CompanyProfile>,
    #[serde(default)]
    pub plants: Vec<PlantProfile>,
    #[serde(default)]
    pub fx_table: FxRateList,
    #[serde(default)]
    pub valuation_policies: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub work_centers: Vec<WorkCenter>,
    #[serde(default)]
    pub routings: Vec<Routing>,
    #[serde(default)]
    pub work_orders: Vec<WorkOrder>,
    #[serde(default)]
    pub vendors: Vec<Vendor>,
    #[serde(default)]
    pub purchase_orders: Vec<PurchaseOrder>,
    #[serde(default)]
    pub mrp_input: Option<MrpInput>,
    #[serde(default)]
    pub eto_projects: Vec<EtoProject>,
    #[serde(default)]
    pub sales_orders: Vec<SalesOrder>,
    #[serde(default)]
    pub transfer_lanes: Vec<TransferLane>,
    #[serde(default)]
    pub ecos: Vec<Eco>,
    #[serde(default)]
    pub eco_blast_reports: Vec<BlastRadiusReport>,
    #[serde(default)]
    pub eco_meshes: BTreeMap<String, EcoMeshPair>,
    #[serde(default)]
    pub field_assets: Vec<InstalledAsset>,
    #[serde(default)]
    pub supersessions: SupersessionMap,
    #[serde(default)]
    pub spare_prices: BTreeMap<String, Money>,
    #[serde(default)]
    pub spare_catalog: Option<SpareCatalog>,
    #[serde(default)]
    pub sap_audit: Option<serde_json::Value>,
    #[serde(default)]
    pub inspections: Vec<InspectionRecord>,
    #[serde(default)]
    pub ncrs: Vec<Ncr>,
    #[serde(default)]
    pub compliance_records: Vec<ComplianceRecord>,
    #[serde(default)]
    pub fiscal_year_summary: Option<FiscalYearSummary>,
    #[serde(default)]
    pub hsm_reconciliation_opt: Option<serde_json::Value>,
}

impl Default for ErpStateSnapshot {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            workspace_name: String::new(),
            fiscal_year: default_fiscal_year(),
            companies: Vec::new(),
            plants: Vec::new(),
            fx_table: FxRateList::default(),
            valuation_policies: BTreeMap::new(),
            work_centers: Vec::new(),
            routings: Vec::new(),
            work_orders: Vec::new(),
            vendors: Vec::new(),
            purchase_orders: Vec::new(),
            mrp_input: None,
            eto_projects: Vec::new(),
            sales_orders: Vec::new(),
            transfer_lanes: Vec::new(),
            ecos: Vec::new(),
            eco_blast_reports: Vec::new(),
            eco_meshes: BTreeMap::new(),
            field_assets: Vec::new(),
            supersessions: SupersessionMap::new(),
            spare_prices: BTreeMap::new(),
            spare_catalog: None,
            sap_audit: None,
            inspections: Vec::new(),
            ncrs: Vec::new(),
            compliance_records: Vec::new(),
            fiscal_year_summary: None,
            hsm_reconciliation_opt: None,
        }
    }
}

impl ErpStateSnapshot {
    /// Loads `state/erp_state.json` if present, or returns a clean default snapshot for bare folders.
    pub fn load_from_workspace(workspace: &Path) -> Result<Self> {
        let state_path = workspace.join("state").join("erp_state.json");
        let mut snap = if state_path.is_file() {
            let raw = fs::read_to_string(&state_path)
                .with_context(|| format!("reading {}", state_path.display()))?;
            serde_json::from_str::<Self>(&raw)
                .with_context(|| format!("parsing {}", state_path.display()))?
        } else {
            let mut s = Self::default();
            if let Some(name) = workspace.file_name().and_then(|n| n.to_str()) {
                s.workspace_name = name.to_string();
            }
            s
        };

        if snap.workspace_name.trim().is_empty() {
            snap.workspace_name = workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("BOMCAD Workspace")
                .to_string();
        }

        discover_compliance_records(workspace, &mut snap.compliance_records);
        Ok(snap)
    }

    pub fn fx_table(&self) -> FxTable {
        self.fx_table.to_fx_table()
    }

    /// Returns all known company codes from master profiles plus any companies discovered in the event store.
    pub fn known_companies(&self, store: &dyn EventStore) -> Vec<CompanyCode> {
        let mut set: BTreeSet<CompanyCode> = self.companies.iter().map(|c| c.code.clone()).collect();
        if let Ok(events) = store.query(&EventFilter::default()) {
            for ev in events {
                set.insert(ev.company);
            }
        }
        set.into_iter().collect()
    }

    pub fn default_company(&self, store: &dyn EventStore) -> CompanyCode {
        if let Some(first) = self.companies.first() {
            return first.code.clone();
        }
        self.known_companies(store)
            .into_iter()
            .next()
            .unwrap_or_else(|| CompanyCode::new("US01"))
    }

    pub fn fiscal_year_range(&self) -> (NaiveDate, NaiveDate) {
        let yr = if self.fiscal_year >= 1970 && self.fiscal_year <= 2100 {
            self.fiscal_year
        } else {
            2026
        };
        let from = NaiveDate::from_ymd_opt(yr, 1, 1).expect("valid Jan 1");
        let to = NaiveDate::from_ymd_opt(yr, 12, 31).expect("valid Dec 31");
        (from, to)
    }

    /// Builds a finite-capacity [`ApsConfig`] from snapshot work centers, routings, and open work orders.
    pub fn build_aps_config(&self, plant_filter: Option<&PlantId>) -> Option<ApsConfig> {
        let work_centers: Vec<WorkCenter> = self
            .work_centers
            .iter()
            .filter(|wc| plant_filter.is_none_or(|p| &wc.plant == p))
            .cloned()
            .collect();
        if work_centers.is_empty() {
            return None;
        }
        let mut routings: BTreeMap<PartId, Routing> = BTreeMap::new();
        for r in &self.routings {
            if plant_filter.is_none_or(|p| &r.plant == p) {
                routings.insert(r.part_id.clone(), r.clone());
            }
        }
        let open_work_orders: Vec<WorkOrder> = self
            .work_orders
            .iter()
            .filter(|wo| {
                wo.status.is_open_for_scheduling()
                    && plant_filter.is_none_or(|p| &wo.plant == p)
            })
            .cloned()
            .collect();

        Some(ApsConfig::new(work_centers, routings, open_work_orders))
    }

    /// Builds a live [`SpareCatalog`] combining explicit `spare_catalog`, `spare_prices`, and
    /// the workspace [`FxTable`] so multi-currency adapter kits resolve consistently across preview
    /// and commit paths.
    pub fn build_spare_catalog(&self) -> SpareCatalog {
        let mut cat = self.spare_catalog.clone().unwrap_or_default();
        for (part_str, price) in &self.spare_prices {
            let pid = PartId::new(part_str.clone());
            if cat.get(&pid).is_none() {
                let desc = self
                    .describe_part(part_str)
                    .unwrap_or_else(|| format!("Spare part {part_str}"));
                cat.insert(SpareCatalogPrice::new(pid, desc, Unit::Ea, *price, 5));
            }
        }
        if cat.fx_table.is_none() {
            cat = cat.with_fx_table(self.fx_table());
        }
        cat
    }

    fn describe_part(&self, part_id: &str) -> Option<String> {
        for asset in &self.field_assets {
            for comp in &asset.as_built_bom {
                if let Some(d) = find_comp_desc(comp, part_id) {
                    return Some(d);
                }
            }
        }
        for po in &self.purchase_orders {
            for l in &po.lines {
                if l.part_id.as_str() == part_id && !l.description.is_empty() {
                    return Some(l.description.clone());
                }
            }
        }
        None
    }

    /// Builds a live multi-plant [`GlobalAtpNetwork`] by replaying [`StockLedger::project`] across
    /// all companies and wiring plant receipts, BOM/MRP masters, finite APS configs, and transfer lanes.
    pub fn build_global_atp_network(&self, store: &dyn EventStore) -> Result<GlobalAtpNetwork> {
        self.build_global_atp_network_for_actor(store, &Actor::system_admin("bomcad-system"))
    }

    /// Builds an `actor`-scoped multi-plant [`GlobalAtpNetwork`] including ONLY companies, plants,
    /// stock ledgers, manufacturing masters, and transfer lanes authorized for `actor`.
    pub fn build_global_atp_network_for_actor(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
    ) -> Result<GlobalAtpNetwork> {
        let mut network = GlobalAtpNetwork::new();

        // Replay live stock ledgers only for authorized companies.
        let mut ledgers: BTreeMap<CompanyCode, StockLedger> = BTreeMap::new();
        for co in self.known_companies(store) {
            if !actor.can_access_scope(&co, None) {
                continue;
            }
            let ledger = StockLedger::project(store, &co)
                .with_context(|| format!("projecting stock ledger for {co}"))?;
            ledgers.insert(co, ledger);
        }

        // Collect authorized plant profiles; if none configured, infer from authorized ledger
        // positions and transfer lanes.
        let mut plant_entries: Vec<(CompanyCode, PlantId, BusinessCalendar)> = self
            .plants
            .iter()
            .filter(|p| actor.can_access_scope(&p.company, Some(&p.id)))
            .map(|p| {
                (
                    p.company.clone(),
                    p.id.clone(),
                    BusinessCalendar::standard_mon_fri(p.calendar_id.clone()),
                )
            })
            .collect();

        if self.plants.is_empty() {
            let mut seen: BTreeSet<(CompanyCode, PlantId)> = BTreeSet::new();
            for (co, ledger) in &ledgers {
                for pos in ledger.positions() {
                    if actor.can_access_scope(co, Some(&pos.key.plant)) {
                        seen.insert((co.clone(), pos.key.plant.clone()));
                    }
                }
            }
            for lane in &self.transfer_lanes {
                if actor.can_access_scope(&lane.from_company, Some(&lane.from_plant)) {
                    seen.insert((lane.from_company.clone(), lane.from_plant.clone()));
                }
                if actor.can_access_scope(&lane.to_company, Some(&lane.to_plant)) {
                    seen.insert((lane.to_company.clone(), lane.to_plant.clone()));
                }
            }
            for (co, plant) in seen {
                let cal = BusinessCalendar::standard_mon_fri(format!("{plant}-STD"));
                plant_entries.push((co, plant, cal));
            }
        }

        let authorized_plants: BTreeSet<PlantId> =
            plant_entries.iter().map(|(_, p, _)| p.clone()).collect();
        let authorized_mrp_parts: BTreeSet<PartId> = self
            .mrp_input
            .as_ref()
            .map(|mrp| {
                mrp.parts
                    .iter()
                    .filter(|p| authorized_plants.contains(&p.plant))
                    .map(|p| p.part_id.clone())
                    .collect()
            })
            .unwrap_or_default();

        for (company, plant, cal) in plant_entries {
            let mut snap = match ledgers.get(&company) {
                Some(ledger) => PlantInventorySnapshot::from_ledger(ledger, plant.clone(), cal),
                None => PlantInventorySnapshot::new(company.clone(), plant.clone(), cal),
            };

            if let Some(mrp) = &self.mrp_input {
                let receipts: Vec<_> = mrp
                    .scheduled_receipts
                    .iter()
                    .filter(|r| r.plant == plant)
                    .cloned()
                    .collect();
                let parts: Vec<_> = mrp
                    .parts
                    .iter()
                    .filter(|p| p.plant == plant)
                    .cloned()
                    .collect();
                let bom_edges: Vec<_> = mrp
                    .bom_edges
                    .iter()
                    .filter(|e| {
                        authorized_mrp_parts.contains(&e.parent)
                            && authorized_mrp_parts.contains(&e.child)
                    })
                    .cloned()
                    .collect();
                let aps = self.build_aps_config(Some(&plant));
                snap = snap
                    .with_scheduled_receipts(receipts)
                    .with_manufacturing(parts, bom_edges, aps);
            }

            network.add_plant(snap);
        }

        for lane in &self.transfer_lanes {
            if actor.can_access_scope(&lane.from_company, Some(&lane.from_plant))
                && actor.can_access_scope(&lane.to_company, Some(&lane.to_plant))
            {
                network.add_lane(lane.clone());
            }
        }

        Ok(network)
    }

    /// Extracts `(anomalies_count, rescue_plans_count)` from `sap_audit` regardless of whether it
    /// was serialized as `ShadowAuditResult`, `FederationAuditReport`, or custom JSON.
    pub fn sap_audit_counts(&self) -> (usize, usize) {
        let Some(audit) = &self.sap_audit else {
            return (0, 0);
        };
        if let Ok(parsed) = serde_json::from_value::<ShadowAuditResult>(audit.clone()) {
            return (parsed.summary.total_anomalies, parsed.summary.rescue_plan_count);
        }
        let anomalies = audit
            .pointer("/summary/total_anomalies")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .or_else(|| {
                audit
                    .get("anomalies")
                    .and_then(|v| v.as_array())
                    .map(Vec::len)
            })
            .unwrap_or(0);
        let rescues = audit
            .pointer("/summary/rescue_plan_count")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .or_else(|| {
                audit
                    .get("rescue_plans")
                    .and_then(|v| v.as_array())
                    .map(Vec::len)
            })
            .unwrap_or(0);
        (anomalies, rescues)
    }

    pub fn company_for_plant(&self, plant: &PlantId) -> Option<CompanyCode> {
        self.plants
            .iter()
            .find(|p| &p.id == plant)
            .map(|p| p.company.clone())
            .or_else(|| {
                self.transfer_lanes
                    .iter()
                    .find(|l| &l.to_plant == plant)
                    .map(|l| l.to_company.clone())
            })
            .or_else(|| {
                self.transfer_lanes
                    .iter()
                    .find(|l| &l.from_plant == plant)
                    .map(|l| l.from_company.clone())
            })
            .or_else(|| {
                self.work_orders
                    .iter()
                    .find(|wo| &wo.plant == plant)
                    .map(|wo| wo.company.clone())
            })
            .or_else(|| {
                self.purchase_orders
                    .iter()
                    .find(|po| &po.plant == plant)
                    .map(|po| po.company.clone())
            })
            .or_else(|| {
                self.sales_orders
                    .iter()
                    .find(|so| &so.plant == plant)
                    .map(|so| so.company.clone())
            })
            .or_else(|| {
                self.field_assets
                    .iter()
                    .find(|a| &a.plant == plant)
                    .map(|a| a.company.clone())
            })
    }

    /// Resolves the owning [`CompanyCode`] for `plant` across master profiles, operational docs,
    /// and persisted `EventStore` envelopes (with country-prefix fallback against known companies).
    pub fn company_for_plant_with_store(
        &self,
        plant: &PlantId,
        store: &dyn EventStore,
    ) -> Option<CompanyCode> {
        if let Some(co) = self.company_for_plant(plant) {
            return Some(co);
        }
        if let Ok(events) = store.query(&EventFilter {
            plant: Some(plant.clone()),
            limit: Some(1),
            ..Default::default()
        }) {
            if let Some(ev) = events.first() {
                return Some(ev.company.clone());
            }
        }
        // Fallback: match plant prefix (e.g. `DE-01` -> `DE01`, `MX-01` -> `MX01`) against known companies.
        let prefix = plant
            .as_str()
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if prefix.len() >= 2 {
            let known = self.known_companies(store);
            let matches: Vec<CompanyCode> = known
                .into_iter()
                .filter(|c| c.as_str().to_ascii_uppercase().starts_with(&prefix))
                .collect();
            if matches.len() == 1 {
                return matches.into_iter().next();
            }
        }
        None
    }

    pub fn reporting_currency(&self) -> Currency {
        self.fiscal_year_summary
            .as_ref()
            .and_then(|s| Currency::new(&s.consolidation_currency).ok())
            .unwrap_or(Currency::USD)
    }
}

fn find_comp_desc(comp: &bomcad_field::AsBuiltComponent, part_id: &str) -> Option<String> {
    if comp.part_id.as_str() == part_id && !comp.description.is_empty() {
        return Some(comp.description.clone());
    }
    for child in &comp.children {
        if let Some(d) = find_comp_desc(child, part_id) {
            return Some(d);
        }
    }
    None
}

/// Strips an optional leading `compliance/` prefix so records persisted relative to workspace root
/// (`compliance/mx-cfdi-001.xml`) and relative to `<workspace>/compliance/` (`mx-cfdi-001.xml`)
/// resolve and deduplicate consistently — while preserving the `compliance/` prefix whenever the
/// remainder starts with `docs/` so `compliance/docs/...` is NEVER confused with `<workspace>/docs/...`.
pub fn normalize_compliance_rel(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("compliance/")
        .or_else(|| trimmed.strip_prefix("compliance\\"))
    {
        let rest_lower = rest.to_ascii_lowercase();
        if rest_lower.starts_with("docs/") || rest_lower.starts_with("docs\\") {
            trimmed
        } else {
            rest
        }
    } else {
        trimmed
    }
}

/// Discovers any compliance `.xml` / `.json` files under `<workspace>/compliance/` that are not
/// already present in `records`. Strictly confines directory traversal to non-symlinked entries
/// inside the canonicalized workspace root.
pub fn discover_compliance_records(workspace: &Path, records: &mut Vec<ComplianceRecord>) {
    for r in records.iter_mut() {
        let normalized = r.filename.replace('\\', "/");
        r.filename = normalize_compliance_rel(&normalized).to_string();
    }
    let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let comp_dir = canon_ws.join("compliance");
    let Some(real_comp_dir) = crate::state::verify_confined_real_dir(&comp_dir, &canon_ws) else {
        return;
    };
    let known: BTreeSet<String> = records.iter().map(|r| r.filename.clone()).collect();
    let mut discovered = Vec::new();
    collect_compliance_files(&canon_ws, &real_comp_dir, &real_comp_dir, &mut discovered);
    discovered.sort();

    for rel in discovered {
        let stored_filename = if rel.to_ascii_lowercase().starts_with("docs/") {
            format!("compliance/{rel}")
        } else {
            rel.clone()
        };
        if known.contains(&stored_filename) {
            continue;
        }
        let lower = rel.to_ascii_lowercase();
        let (jurisdiction, format, company) = if lower.contains("pagos") {
            ("MX", "mx-cfdi-4.0-pagos20-xml", "MX01")
        } else if lower.contains("cancel") && (lower.contains("mx") || lower.contains("cfdi")) {
            ("MX", "mx-cfdi-cancelacion-acuse-xml", "MX01")
        } else if lower.contains("cfdi") || lower.starts_with("mx-") {
            ("MX", "cfdi-4.0", "MX01")
        } else if lower.contains("gobd") || lower.ends_with("index.xml") {
            ("DE", "gobd-gdpdu-index", "DE01")
        } else if lower.contains("peppol") {
            ("DE", "peppol-bis-3.0-ubl-2.1", "DE01")
        } else if lower.contains("xrechnung") || lower.starts_with("de-") {
            ("DE", "xrechnung-3.0-ubl-2.1", "DE01")
        } else if lower.contains("fec") && lower.ends_with(".txt") {
            ("FR", "fr-fec-txt", "FR01")
        } else if lower.contains("facturx") || lower.contains("factur-x") || lower.starts_with("fr-")
        {
            if lower.ends_with(".pdf") {
                ("FR", "factur-x-pdfa3b-hybrid", "FR01")
            } else {
                ("FR", "factur-x-en16931-cii-xml", "FR01")
            }
        } else if lower.contains("fatturapa") || lower.starts_with("it-") {
            ("IT", "it-fatturapa-v1.2.2-fpr12", "IT01")
        } else if lower.contains("nfe") || lower.starts_with("br-") {
            ("BR", "br-nfe-4.00-xml", "BR01")
        } else if (lower.contains("gst") || lower.starts_with("in-")) && lower.ends_with(".json") {
            ("IN", "in-gst-einvoice-v1.1-json", "IN01")
        } else if lower.contains("us-") && lower.ends_with(".json") {
            ("US", "us-sales-tax-json-v1", "US01")
        } else {
            continue;
        };
        let id = stored_filename
            .replace(['/', '\\', '.'], "-")
            .trim_matches('-')
            .to_string();
        records.push(ComplianceRecord {
            id,
            jurisdiction: jurisdiction.to_string(),
            format: format.to_string(),
            filename: stored_filename,
            invoice_id: Path::new(&rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&rel)
                .to_string(),
            company: company.to_string(),
            fiscal_uuid: None,
            valid: false,
            validator: "pending-validation".to_string(),
            errors: Vec::new(),
            warnings: Vec::new(),
            summary: format!("Discovered artifact {rel}"),
        });
    }
}

fn collect_compliance_files(
    canon_ws: &Path,
    base: &Path,
    dir: &Path,
    out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(canon_entry) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon_entry.starts_with(canon_ws) || !canon_entry.starts_with(base) {
            continue;
        }
        if meta.is_dir() {
            collect_compliance_files(canon_ws, base, &canon_entry, out);
        } else if meta.is_file()
            && let Some(ext) = canon_entry.extension().and_then(|e| e.to_str())
        {
            let ext_lower = ext.to_ascii_lowercase();
            if matches!(ext_lower.as_str(), "xml" | "json" | "txt" | "pdf")
                && let Ok(rel) = canon_entry.strip_prefix(base)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

/// Resolves a read-only `homesodamachine` checkout path if present on disk.
pub fn detect_hsm_root(workspace: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.join("hardware/ledger/materials.json").is_file() {
            return Some(p.to_path_buf());
        }
        return None;
    }
    if workspace.join("hardware/ledger/materials.json").is_file() {
        return Some(workspace.to_path_buf());
    }
    if let Some(env_root) = std::env::var("BOMCAD_HSM_ROOT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        && env_root.join("hardware/ledger/materials.json").is_file()
    {
        return Some(env_root);
    }
    None
}

/// Resolves the unified web application static bundle (`web/app/dist/` preferred, falling back
/// to legacy `web/erp/` only if not yet built) given optional `--web-dir`, workspace, CWD,
/// executable, and compile-time repo root.
pub fn locate_web_erp_dir(explicit: Option<&Path>, workspace: &Path) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if dir.is_dir() {
            return Some(dir.to_path_buf());
        }
    }
    let mut roots = Vec::new();
    roots.push(workspace.to_path_buf());
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            roots.push(anc.to_path_buf());
        }
    }
    if let Some(m) = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        roots.push(m.to_path_buf());
    }
    // Prefer built unified React 19 / TS / Offline PWA bundle (`web/app/dist`).
    for root in &roots {
        let dist = root.join("web").join("app").join("dist");
        if dist.join("index.html").is_file() {
            return Some(dist);
        }
    }
    // Fallback to legacy `web/erp/` if unified bundle has not been built.
    roots
        .into_iter()
        .map(|r| r.join("web").join("erp"))
        .find(|p| p.is_dir())
}

/// Resolves `web/viewer/` static directory for `<bomcad-viewer>`.
pub fn locate_web_viewer_dir(web_erp_dir: Option<&Path>, workspace: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(erp) = web_erp_dir {
        if let Some(parent) = erp.parent() {
            candidates.push(parent.join("viewer"));
            if let Some(grandparent) = parent.parent() {
                candidates.push(grandparent.join("viewer"));
            }
        }
    }
    candidates.push(workspace.join("web").join("viewer"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("web").join("viewer"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            candidates.push(anc.join("web").join("viewer"));
        }
    }
    let manifest_repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(|p| p.join("web").join("viewer"));
    if let Some(m) = manifest_repo {
        candidates.push(m);
    }
    candidates.into_iter().find(|p| p.is_dir())
}

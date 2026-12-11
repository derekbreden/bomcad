//! `bomcad-project` — Unified hardware project loader, BOM/labor/machine/investment calculator,
//! stock ledger & lot optimizer, change feed, shop guide/drawing discovery, clearance fit catalog,
//! fuzzy search engine, project checks, and built-in Bench Valve Module (BVM-0001) sample product.

#![recursion_limit = "256"]

pub mod bom_cost;
pub mod changes;
pub mod checks;
pub mod fits;
pub mod guides;
pub mod materials;
pub mod sample;
pub mod sample_pdf;
pub mod search;
pub mod stock;
pub mod types;

pub use types::*;

use crate::bom_cost::{
    AllocatedPartCosts, BomLine, CostRollup, DEFAULT_INVESTMENT_SCENARIO_USD,
    DEFAULT_SALE_PRICE_USD, InvestmentRollup, LaborRollup, MachineRollup, allocate_part_costs,
    build_part_rollups, compute_cost_rollup, compute_recovery, extract_sourcing_providers,
    material_cost_summary, read_bom_lines, read_investment_rollup, read_labor_rollup,
    read_machine_rollup,
};
use crate::changes::discover_changes;
use crate::checks::run_project_checks;
use crate::fits::{discover_fits, fit_item_from_computed};
use crate::guides::discover_guides;
use crate::materials::{
    BomcadToml, MaterialCatalog, base_material_item, build_assemblies_list, build_model_bindings,
    classify_acquisition_group, compute_derived_contexts, detect_layout, load_material_catalog,
    material_for_file, own_primary_model, read_bomcad_toml, resolve_body_material,
    resolve_model_disk_path,
};
use crate::sample::{
    ensure_sample_project, materialize_sample_project_at, sample_plates_with_thumbs,
};
use crate::search::search_project;
use crate::stock::{
    BatchForecastFile, MaterialStockState, build_plan_response, material_stock_summary,
    project_production_forecast, read_batch_forecast_file, read_material_stock,
    record_stock_event as record_stock_event_atomic,
};
use anyhow::{Result, anyhow};
use bomcad_mesh::sample::{build_sample_part_scene, build_sample_scene};
use bomcad_mesh::spatial::{
    check_overlap as mesh_check_overlap, compute_fit as mesh_compute_fit,
    measure_gap as mesh_measure_gap, raycast_scene as mesh_raycast_scene,
    section_scene as mesh_section_scene, where_solid as mesh_where_solid,
};
use bomcad_mesh::types::{
    ComputedFitResult, GapResult, OverlapResult, RayHit, Scene, SectionResult, WhereResult,
};
use bomcad_print::catalog::{discover_plates, load_playback_for_id};
use bomcad_print::sample::sample_playback;
use bomcad_print::types::{PlateSummary, PrintPlayback};
use bomcad_render::{RenderOptions, render_scene_png};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SCENE_CACHE_CAPACITY: usize = 6;

struct SceneLruCache {
    entries: HashMap<String, Arc<Scene>>,
    order: VecDeque<String>,
}

impl SceneLruCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<Scene>> {
        let scene = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        Some(scene)
    }

    fn insert(&mut self, key: String, scene: Arc<Scene>) {
        if self.entries.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        } else if self.entries.len() >= SCENE_CACHE_CAPACITY
            && let Some(evict) = self.order.pop_front()
        {
            self.entries.remove(&evict);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, scene);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

/// Active hardware project session with lazy LRU 3D scene cache and unified query APIs.
pub struct ProjectSession {
    root_path: PathBuf,
    hardware_dir: PathBuf,
    ledger_dir: PathBuf,
    is_sample: bool,
    name: String,
    toml_cfg: BomcadToml,
    catalog: MaterialCatalog,
    models: Vec<ModelSummary>,
    default_model_key: Option<String>,
    bom_lines: Vec<BomLine>,
    cost_rollup: CostRollup,
    labor: LaborRollup,
    machine: MachineRollup,
    investment: Option<InvestmentRollup>,
    allocated_costs: AllocatedPartCosts,
    stock: MaterialStockState,
    batch_forecast: Option<BatchForecastFile>,
    plates: Vec<PlateSummary>,
    changes: Vec<ChangeEntry>,
    guides: Vec<GuideDocument>,
    fits: Vec<FitItem>,
    enriched_materials: Vec<MaterialItem>,
    assemblies: Vec<AssemblyEntry>,
    scene_cache: Mutex<SceneLruCache>,
}

impl ProjectSession {
    /// Opens the built-in Sample Product ("Bench Valve Module (BVM-0001)").
    pub fn open_sample() -> Result<Self> {
        let dir = ensure_sample_project()?;
        Self::open_internal(dir, true)
    }

    /// Opens the built-in Sample Product materialized into a caller-specified directory.
    pub fn open_sample_at(dir: impl AsRef<Path>) -> Result<Self> {
        materialize_sample_project_at(dir.as_ref())?;
        Self::open_internal(dir.as_ref().to_path_buf(), true)
    }

    /// Opens any local hardware project folder (`homesodamachine`, custom `materials.json` repo,
    /// or generic folder containing CAD/mesh/PDF/BOM files).
    pub fn open_folder(path: impl AsRef<Path>) -> Result<Self> {
        let raw = path.as_ref();
        let root = std::fs::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
        if !root.is_dir() {
            return Err(anyhow!("Project folder does not exist: {}", root.display()));
        }
        Self::open_internal(root, false)
    }

    /// Reloads all project files from disk and clears the 3D scene cache.
    pub fn reload(&mut self) -> Result<()> {
        let fresh = Self::open_internal(self.root_path.clone(), self.is_sample)?;
        *self = fresh;
        Ok(())
    }

    fn open_internal(root_path: PathBuf, is_sample: bool) -> Result<Self> {
        let (hardware_dir, ledger_dir) = detect_layout(&root_path);
        let toml_cfg = read_bomcad_toml(&root_path);
        let (catalog, mut models) = load_material_catalog(&root_path, &hardware_dir, &ledger_dir)?;

        // For the built-in sample product, expose all modeled sample scenes directly in `models`.
        if is_sample && models.is_empty() {
            models = build_sample_model_summaries(&catalog);
        }

        let bom_lines = read_bom_lines(&root_path, &hardware_dir, &ledger_dir);
        let cost_rollup = compute_cost_rollup(&bom_lines);
        let labor = read_labor_rollup(&ledger_dir);
        let machine = read_machine_rollup(&ledger_dir);
        let investment = read_investment_rollup(&ledger_dir);
        let allocated_costs = allocate_part_costs(&catalog, &bom_lines, &labor)?;
        let stock = read_material_stock(&ledger_dir, &catalog, &bom_lines);
        let batch_forecast = read_batch_forecast_file(&ledger_dir);

        let plates = if is_sample {
            sample_plates_with_thumbs(&root_path)
        } else {
            discover_plates(&root_path)
        };
        let changes = discover_changes(&root_path);
        let guides = discover_guides(&hardware_dir, &catalog);
        let fits = discover_fits(&root_path, &hardware_dir, &ledger_dir, &catalog);

        let default_model_key = select_default_model_key(&toml_cfg, &catalog, &models, is_sample);
        let name = derive_project_name(&root_path, &toml_cfg, &catalog, is_sample);

        let assemblies = build_assemblies_list(&catalog, &root_path, &hardware_dir);
        let enriched_materials = build_enriched_materials(
            &root_path,
            &hardware_dir,
            &catalog,
            &bom_lines,
            &allocated_costs,
            &stock,
            &plates,
            &guides,
            &fits,
        );

        Ok(Self {
            root_path,
            hardware_dir,
            ledger_dir,
            is_sample,
            name,
            toml_cfg,
            catalog,
            models,
            default_model_key,
            bom_lines,
            cost_rollup,
            labor,
            machine,
            investment,
            allocated_costs,
            stock,
            batch_forecast,
            plates,
            changes,
            guides,
            fits,
            enriched_materials,
            assemblies,
            scene_cache: Mutex::new(SceneLruCache::new()),
        })
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    pub fn hardware_dir(&self) -> &Path {
        &self.hardware_dir
    }

    pub fn ledger_dir(&self) -> &Path {
        &self.ledger_dir
    }

    pub fn is_sample(&self) -> bool {
        self.is_sample
    }

    pub fn project_name(&self) -> &str {
        &self.name
    }

    pub fn default_model_key(&self) -> Option<&str> {
        self.default_model_key.as_deref()
    }

    pub fn models(&self) -> Vec<ModelSummary> {
        self.models.clone()
    }

    /// Returns a high-level project overview with live counts and check summary.
    pub fn overview(&self) -> ProjectOverview {
        let checks = self.checks(None);
        let guides_count = self.guides.iter().filter(|g| g.kind == "guide").count();
        let drawings_count = self.guides.iter().filter(|g| g.kind == "drawing").count();
        let parts_count = self
            .enriched_materials
            .iter()
            .filter(|m| m.kind != "assembly")
            .count();

        ProjectOverview {
            name: self.name.clone(),
            is_sample: self.is_sample,
            root_path: self.root_path.to_string_lossy().to_string(),
            stats: ProjectStats {
                parts_count,
                materials_count: self.enriched_materials.len(),
                plates_count: self.plates.len(),
                changes_count: self.changes.len(),
                guides_count,
                drawings_count,
                fits_count: self.fits.len(),
                checks_passed: checks.passed,
                checks_warn: checks.warnings,
                checks_fail: checks.failures,
            },
            default_model_key: self.default_model_key.clone(),
            models_list: self.models.clone(),
        }
    }

    /// Returns the complete parts & materials catalog response.
    pub fn parts(&self) -> PartsResponse {
        PartsResponse {
            roots: self.catalog.roots.clone(),
            cost_root: self.catalog.cost_root.clone(),
            default_model_key: self.default_model_key.clone(),
            materials: self.enriched_materials.clone(),
            assemblies: self.assemblies.clone(),
            models: self.models.clone(),
        }
    }

    /// Looks up a single enriched material item by ID.
    pub fn material(&self, id: &str) -> Option<MaterialItem> {
        self.enriched_materials
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(id))
            .cloned()
    }

    pub fn plates(&self) -> Vec<PlateSummary> {
        self.plates.clone()
    }

    /// Loads full multi-layer print playback for a plate ID, material ID, or direct file path.
    pub fn load_playback(&self, plate_or_material_id: &str) -> Result<PrintPlayback> {
        if self.is_sample
            && let Some(pb) = sample_playback(plate_or_material_id)
        {
            return Ok(pb);
        }
        load_playback_for_id(&self.root_path, plate_or_material_id)
    }

    pub fn changes(&self) -> Vec<ChangeEntry> {
        self.changes.clone()
    }

    pub fn change(&self, id: &str) -> Option<ChangeEntry> {
        self.changes.iter().find(|c| c.id == id).cloned()
    }

    pub fn guides(&self) -> Vec<GuideDocument> {
        self.guides.clone()
    }

    pub fn guide(&self, id: &str) -> Option<GuideDocument> {
        self.guides
            .iter()
            .find(|g| g.id == id || g.path == id)
            .cloned()
    }

    pub fn fits(&self) -> Vec<FitItem> {
        self.fits.clone()
    }

    /// Computes the complete Cost, Labor, Machine Time, Recovery & Production Forecast dashboard.
    pub fn cost_dashboard(&self, finish: Option<&str>, horizon: Option<u32>) -> CostDashboard {
        let finish_str = finish.unwrap_or("white");
        let horizon = horizon.unwrap_or(if self.is_sample { 10 } else { 20 }).clamp(1, 20);

        let parts_total_usd = self.cost_rollup.total_usd;
        let labor_rate = if self.labor.rate > 0.0 {
            self.labor.rate
        } else {
            self.toml_cfg.project.labor_rate_per_hour.unwrap_or(0.0)
        };
        let labor_usd = ((self.labor.minutes / 60.0) * labor_rate * 100.0).round() / 100.0;
        let unit_cost_usd = ((parts_total_usd + labor_usd) * 100.0).round() / 100.0;

        let sale_price_usd = self
            .toml_cfg
            .project
            .sale_price_usd
            .unwrap_or_else(|| if self.investment.is_some() { DEFAULT_SALE_PRICE_USD } else { 0.0 });
        let scenario_target_usd = self
            .toml_cfg
            .project
            .investment_scenario_usd
            .unwrap_or(DEFAULT_INVESTMENT_SCENARIO_USD);
        let investment_total = self.investment.as_ref().map(|i| i.total_usd);
        let (contribution_usd, break_even_low, break_even_high) = compute_recovery(
            unit_cost_usd,
            investment_total,
            sale_price_usd,
            scenario_target_usd,
        );

        let (units, shortages_for_horizon) = project_production_forecast(
            &self.catalog,
            &self.stock,
            self.batch_forecast.as_ref(),
            finish_str,
            horizon,
        );

        let mut rollup_opts = BTreeMap::new();
        rollup_opts.insert("finish".to_string(), finish_str.to_string());
        let part_rollups = build_part_rollups(&self.catalog, &self.allocated_costs, &rollup_opts);

        CostDashboard {
            finish: finish_str.to_string(),
            horizon,
            stock_as_of: self.stock.as_of.clone(),
            checked_at: self
                .batch_forecast
                .as_ref()
                .and_then(|b| b.checked_at.clone()),
            tax_rate: self
                .batch_forecast
                .as_ref()
                .map(|b| b.tax_rate)
                .unwrap_or(0.0),
            partial: self.cost_rollup.unpriced_count > 0,
            parts_total_usd,
            bom_line_count: self.cost_rollup.row_count,
            unpriced_line_count: self.cost_rollup.unpriced_count,
            labor_minutes: self.labor.minutes,
            labor_usd,
            labor_rate_per_hour: labor_rate,
            labor_op_count: self.labor.op_count,
            batch_size: self.labor.batch_size,
            unit_cost_usd,
            recovery_cost_usd: investment_total.map(|_| unit_cost_usd),
            print_hours: self.machine.print_hours,
            print_wall_hours: self.machine.print_wall_hours,
            printers: self.machine.printers,
            units_per_year: self.machine.units_per_year,
            turn_days: self.machine.turn_days,
            investment_total_usd: investment_total,
            investment_rows: self
                .investment
                .as_ref()
                .map(|i| i.rows.clone())
                .unwrap_or_default(),
            sale_price_usd,
            contribution_usd,
            break_even_low,
            break_even_high,
            categories: self.cost_rollup.categories.clone(),
            labor_categories: self.labor.categories.clone(),
            machine_processes: self.machine.processes.clone(),
            units,
            shortages_for_horizon,
            part_rollups,
        }
    }

    /// Computes a Build Plan for `quantity` units of `material_id` (defaulting to the project's root).
    pub fn build_plan(
        &self,
        material_id: Option<&str>,
        quantity: u32,
        finish: Option<&str>,
    ) -> Result<BuildPlanResponse> {
        let target_id = material_id
            .or_else(|| self.catalog.root_id())
            .ok_or_else(|| anyhow!("No root material found in project"))?;
        let finish_str = finish.unwrap_or("white");
        let mut opts = BTreeMap::new();
        opts.insert("finish".to_string(), finish_str.to_string());
        let mut memo = HashMap::new();
        let rollup = bom_cost::rollup_cost(
            &self.catalog,
            &self.allocated_costs,
            target_id,
            &opts,
            &mut memo,
        );
        let print_hours = if self.catalog.root_id() == Some(target_id) {
            self.machine.print_hours
        } else {
            0.0
        };
        build_plan_response(
            &self.catalog,
            &self.stock,
            target_id,
            quantity.max(1),
            finish_str,
            rollup.minutes,
            print_hours,
            true,
        )
    }

    /// Unified fuzzy search across materials, locations, print plates, guides, drawings, fits, and changes.
    pub fn search(&self, query: &str, limit: usize) -> SearchResponse {
        search_project(
            query,
            limit,
            &self.enriched_materials,
            &self.plates,
            &self.guides,
            &self.fits,
            &self.changes,
        )
    }

    /// Runs engineering health checks across BOM, stock, fits, plates, guides, and any cached default 3D scene.
    pub fn checks(&self, finish: Option<&str>) -> ChecksReport {
        let finish_str = finish.unwrap_or("white");
        let cached_default = self.default_model_key.as_deref().and_then(|key| {
            self.scene_cache
                .lock()
                .ok()
                .and_then(|cache| cache.entries.get(key).cloned())
        });
        run_project_checks(
            &self.catalog,
            &self.bom_lines,
            &self.stock,
            &self.fits,
            &self.plates,
            &self.guides,
            cached_default.as_deref(),
            finish_str,
        )
    }

    /// Atomically records a `receipt`, `count`, or `completion` event to `stock.json` and refreshes stock state.
    pub fn record_stock_event(&mut self, input: &StockEventInput) -> Result<StockEventResult> {
        let res =
            record_stock_event_atomic(&self.ledger_dir, &self.catalog, &self.bom_lines, input)?;
        // Refresh stock state & enriched material stock badges immediately
        self.stock = read_material_stock(&self.ledger_dir, &self.catalog, &self.bom_lines);
        self.enriched_materials = build_enriched_materials(
            &self.root_path,
            &self.hardware_dir,
            &self.catalog,
            &self.bom_lines,
            &self.allocated_costs,
            &self.stock,
            &self.plates,
            &self.guides,
            &self.fits,
        );
        Ok(res)
    }

    /// Loads (or retrieves from the lazy LRU cache) a 3D `Scene`, annotating BOM material IDs onto solids.
    pub fn load_scene(&self, model_key: Option<&str>) -> Result<Arc<Scene>> {
        let key = model_key
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or(self.default_model_key.as_deref())
            .ok_or_else(|| anyhow!("No 3D model available in this project"))?;

        if let Ok(mut cache) = self.scene_cache.lock()
            && let Some(hit) = cache.get(key)
        {
            return Ok(hit);
        }

        let mut scene = if self.is_sample {
            build_sample_part_scene(key).unwrap_or_else(build_sample_scene)
        } else {
            let disk_path =
                resolve_model_disk_path(&self.root_path, &self.hardware_dir, key).ok_or_else(
                    || anyhow!("Could not find 3D model '{key}' in {}", self.root_path.display()),
                )?;
            bomcad_mesh::load_scene(&disk_path, Some(&self.root_path))?
        };
        scene.model_key = key.to_string();

        // Populate `solid.material_id` from BOM body bindings if not already populated
        self.annotate_scene_materials(key, &mut scene);

        let arc = Arc::new(scene);
        if let Ok(mut cache) = self.scene_cache.lock() {
            cache.insert(key.to_string(), arc.clone());
        }
        Ok(arc)
    }

    fn annotate_scene_materials(&self, model_key: &str, scene: &mut Scene) {
        let Some(parent) = material_for_file(&self.catalog, model_key) else {
            return;
        };
        let mut opts = BTreeMap::new();
        opts.insert("finish".to_string(), "black".to_string());
        let bindings = build_model_bindings(&self.catalog, &parent.id, &opts);
        for solid in &mut scene.solids {
            if solid.material_id.is_none() {
                solid.material_id =
                    resolve_body_material(&self.catalog, &parent.id, &bindings, &solid.name);
            }
        }
    }

    /// Resolves a CAD body name inside `model_key` to its BOM material ID.
    pub fn resolve_solid_material(&self, model_key: &str, solid_name: &str) -> Option<String> {
        let parent = material_for_file(&self.catalog, model_key)?;
        let mut opts = BTreeMap::new();
        opts.insert("finish".to_string(), "black".to_string());
        let bindings = build_model_bindings(&self.catalog, &parent.id, &opts);
        resolve_body_material(&self.catalog, &parent.id, &bindings, solid_name)
    }

    pub fn where_solid(&self, model_key: Option<&str>, query: &str) -> Result<WhereResult> {
        let scene = self.load_scene(model_key)?;
        mesh_where_solid(&scene, query)
    }

    pub fn measure_gap(
        &self,
        model_key: Option<&str>,
        solid_a: &str,
        solid_b: &str,
    ) -> Result<GapResult> {
        let scene = self.load_scene(model_key)?;
        mesh_measure_gap(&scene, solid_a, solid_b)
    }

    pub fn check_overlap(
        &self,
        model_key: Option<&str>,
        solid_a: &str,
        solid_b: &str,
    ) -> Result<OverlapResult> {
        let scene = self.load_scene(model_key)?;
        mesh_check_overlap(&scene, solid_a, solid_b)
    }

    pub fn raycast(
        &self,
        model_key: Option<&str>,
        origin: [f64; 3],
        dir: [f64; 3],
        hidden: &[String],
    ) -> Result<Option<RayHit>> {
        let scene = self.load_scene(model_key)?;
        Ok(mesh_raycast_scene(&scene, origin, dir, hidden))
    }

    pub fn section(
        &self,
        model_key: Option<&str>,
        normal: [f64; 3],
        offset_mm: f64,
    ) -> Result<SectionResult> {
        let scene = self.load_scene(model_key)?;
        Ok(mesh_section_scene(&scene, normal, offset_mm))
    }

    /// Computes a live 3D clearance fit between ANY two solids in a loaded scene.
    pub fn compute_live_fit(
        &self,
        model_key: Option<&str>,
        solid_a: &str,
        solid_b: &str,
        motion: &str,
    ) -> Result<(ComputedFitResult, FitItem)> {
        let scene = self.load_scene(model_key)?;
        let computed = mesh_compute_fit(&scene, solid_a, solid_b, motion)?;
        let host_mat = self
            .resolve_solid_material(&scene.model_key, &computed.solid_a)
            .or_else(|| {
                scene
                    .solids
                    .iter()
                    .find(|s| s.name == computed.solid_a)
                    .and_then(|s| s.material_id.clone())
            });
        let mate_mat = self
            .resolve_solid_material(&scene.model_key, &computed.solid_b)
            .or_else(|| {
                scene
                    .solids
                    .iter()
                    .find(|s| s.name == computed.solid_b)
                    .and_then(|s| s.material_id.clone())
            });
        let item = fit_item_from_computed(
            &computed,
            Some(scene.model_key.clone()),
            host_mat,
            mate_mat,
            &self.catalog,
        );
        Ok((computed, item))
    }

    /// Renders a studio PBR PNG of a loaded 3D scene using `bomcad-render`.
    pub fn render_png(&self, model_key: Option<&str>, opts: &RenderOptions) -> Result<Vec<u8>> {
        let scene = self.load_scene(model_key)?;
        render_scene_png(&scene, opts)
    }

    /// Clears the in-memory 3D scene LRU cache to reclaim RAM on constrained machines.
    pub fn clear_scene_cache(&self) {
        if let Ok(mut cache) = self.scene_cache.lock() {
            cache.clear();
        }
    }
}

fn select_default_model_key(
    toml_cfg: &BomcadToml,
    catalog: &MaterialCatalog,
    models: &[ModelSummary],
    is_sample: bool,
) -> Option<String> {
    if is_sample {
        return Some("bench-valve-module".to_string());
    }
    if let Some(ref cfg_def) = toml_cfg.project.default_model
        && models.iter().any(|m| &m.key == cfg_def)
    {
        return Some(cfg_def.clone());
    }
    // Prefer root assembly own model (e.g. HSM-0001 -> manifold-layout/enclosure-assembly.step)
    for root_id in &catalog.roots {
        if let Some(mat) = catalog.get(root_id)
            && let Some(own) = own_primary_model(mat)
            && models.iter().any(|m| m.key == own.file)
        {
            return Some(own.file.clone());
        }
    }
    if let Some(cr) = &catalog.cost_root
        && let Some(mat) = catalog.get(cr)
        && let Some(own) = own_primary_model(mat)
        && models.iter().any(|m| m.key == own.file)
    {
        return Some(own.file.clone());
    }
    models.first().map(|m| m.key.clone())
}

fn derive_project_name(
    root_path: &Path,
    toml_cfg: &BomcadToml,
    catalog: &MaterialCatalog,
    is_sample: bool,
) -> String {
    if is_sample {
        return "Bench Valve Module (BVM-0001)".to_string();
    }
    if let Some(ref n) = toml_cfg.project.name
        && !n.trim().is_empty()
    {
        return n.clone();
    }
    if catalog.contains("HSM-0001") {
        return "Home Soda Machine".to_string();
    }
    if let Some(root_id) = catalog.root_id()
        && let Some(mat) = catalog.get(root_id)
        && !mat.description.trim().is_empty()
    {
        return mat.description.clone();
    }
    root_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Hardware Project")
        .to_string()
}

fn build_sample_model_summaries(catalog: &MaterialCatalog) -> Vec<ModelSummary> {
    let mut out = Vec::new();
    for mat in &catalog.materials {
        if let Some(m) = own_primary_model(mat) {
            out.push(ModelSummary {
                key: m.file.clone(),
                name: mat.description.clone(),
                path: format!("sample://{}", m.file),
                format: "sample".to_string(),
                material_id: Some(mat.id.clone()),
            });
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_enriched_materials(
    project_root: &Path,
    hardware_dir: &Path,
    catalog: &MaterialCatalog,
    bom_lines: &[BomLine],
    allocated: &AllocatedPartCosts,
    stock: &MaterialStockState,
    plates: &[PlateSummary],
    guides: &[GuideDocument],
    fits: &[FitItem],
) -> Vec<MaterialItem> {
    let mut default_opts = BTreeMap::new();
    default_opts.insert("finish".to_string(), "black".to_string());
    let derived_contexts = compute_derived_contexts(catalog, &default_opts);
    let providers = extract_sourcing_providers(bom_lines);

    let mut print_mats: HashSet<String> = HashSet::new();
    for plate in plates {
        if !plate.material.is_empty() {
            print_mats.insert(plate.material.clone());
        }
        for p in &plate.parts {
            if !p.material.is_empty() {
                print_mats.insert(p.material.clone());
            }
        }
    }

    let mut fit_mats: HashSet<String> = HashSet::new();
    for f in fits {
        fit_mats.insert(f.host_material.clone());
        fit_mats.insert(f.mate_material.clone());
    }

    let mut drawing_mats: HashSet<String> = HashSet::new();
    for g in guides {
        if g.kind == "drawing"
            && let Some(ref owner) = g.owner_material_id
        {
            drawing_mats.insert(owner.clone());
        }
    }

    let mut cost_memo = HashMap::new();
    let mut out = Vec::with_capacity(catalog.materials.len());

    for mat in &catalog.materials {
        let mut item = base_material_item(
            catalog,
            mat,
            &derived_contexts,
            &default_opts,
            project_root,
            hardware_dir,
        );
        let provider = providers.get(&mat.id).cloned();
        let has_print = print_mats.contains(&mat.id);
        item.provider = provider.clone();
        item.has_print = has_print;
        item.has_fit = fit_mats.contains(&mat.id);
        item.has_drawing |= drawing_mats.contains(&mat.id);
        item.acquisition_group =
            classify_acquisition_group(mat, provider.as_deref(), has_print);
        item.cost =
            material_cost_summary(catalog, allocated, &mat.id, &default_opts, &mut cost_memo);
        item.stock = material_stock_summary(catalog, stock, &mat.id, "white");
        out.push(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bom_cost::{
        compute_cost_rollup, parse_bom_csv, parse_bom_md, parse_labor_md, parse_run,
        plain_markdown, run_minutes, strip_pack,
    };
    use crate::sample_pdf::{generate_assembly_guide_pdf, generate_manifold_drawing_pdf};
    use crate::search::damerau_levenshtein;
    use crate::stock::{PurchaseOption, PurchaseTier, generate_uuid, optimize_purchase};

    fn unique_temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bomcad-test-{label}-{}", generate_uuid()))
    }

    #[test]
    fn test_pdf_writer_valid_structure() {
        let guide = generate_assembly_guide_pdf();
        assert!(guide.starts_with(b"%PDF-1.4\n"));
        assert!(guide.ends_with(b"%%EOF\n"));
        let guide_str = String::from_utf8_lossy(&guide);
        assert!(guide_str.contains("/Count 4"));
        assert!(guide_str.contains("xref"));
        assert!(guide_str.contains("startxref"));

        let drawing = generate_manifold_drawing_pdf();
        assert!(drawing.starts_with(b"%PDF-1.4\n"));
        assert!(drawing.ends_with(b"%%EOF\n"));
        let dwg_str = String::from_utf8_lossy(&drawing);
        assert!(dwg_str.contains("/Count 1"));
        assert!(dwg_str.contains("DWG-BVM-0002"));
    }

    #[test]
    fn test_bom_and_labor_parsers_and_run_minutes() {
        assert_eq!(
            plain_markdown("**[10](SOLENOIDS)** `test` <!--@tag-->"),
            "10 test"
        );
        assert_eq!(
            strip_pack("FKM O-Ring Dash-012 (25-pk), 10 pcs"),
            "FKM O-Ring Dash-012"
        );

        let bom_md = r#"
## 1. Electronics
| Part | Notes | Qty | Unit $ | Line $ |
|---|---|---:|---:|---:|
| [Main PCB (10-pk)](https://jlcpcb.com/) | rev B | 1 | $70.20 | $70.20 <!--@electronics--><!--parts P-0001--> |
| Unpriced Seal | TBD | — | — | — <!--@consumables--><!--parts P-0002--> |

## 7. Printed
| Part | Qty | Material | Mass (kg) | $ |
|---|---:|---|---:|---:|
| Bracket | 1 | PET-GF (black, white) | 0.050 | $1.25 <!--@printed--><!--parts P-0003--> |
| **Printed parts total** | | | **0.050** | **$1.25** |
"#;
        let lines = parse_bom_md(bom_md);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].name, "Main PCB");
        assert_eq!(lines[0].usd, Some(70.20));
        assert_eq!(lines[1].usd, None);
        assert_eq!(lines[2].stock.as_deref(), Some("PET-GF"));
        assert!((lines[2].measure.as_ref().unwrap().value - 0.050).abs() < 1e-6);

        let rollup = compute_cost_rollup(&lines);
        assert!((rollup.total_usd - 71.45).abs() < 1e-6);
        assert_eq!(rollup.unpriced_count, 1);

        let csv = "part,sku,qty,unit_cost,category,stock\nMotor,MTR-1,2,$15.50,pumps,6\n";
        let csv_lines = parse_bom_csv(csv);
        assert_eq!(csv_lines.len(), 1);
        assert_eq!(csv_lines[0].usd, Some(31.0));
        assert_eq!(csv_lines[0].csv_stock_on_hand, Some(6.0));

        let run = parse_run("15 m setup a plate of 30 · 30 s a float · 3 a machine").unwrap();
        assert_eq!(run_minutes(&run, 10), 3.0);
        assert_eq!(run_minutes(&run, 5), 4.5);

        let labor_md = r#"
Rate [$100](LABOR_RATE) batch [10](BATCH_SIZE).
## 1. Machining
| Operation | Procedure | Notes | Run | Minutes |
|---|---|---|---|---:|
| Drill bore | doc | note | 10 m setup a batch · 2 m a plate · 2 a machine | 5 <!--parts P-0001--> |
| **Machining** | | | | **5** |
"#;
        let labor = parse_labor_md(labor_md);
        assert_eq!(labor.rate, 100.0);
        assert_eq!(labor.batch_size, Some(10));
        assert_eq!(labor.minutes, 5.0);
        assert_eq!(labor.op_count, 1);
        assert!(labor.operations[0].run.is_some());
    }

    #[test]
    fn test_1d_dp_lot_optimizer() {
        let options = vec![
            PurchaseOption {
                label: "5-pack".to_string(),
                quantity: 5.0,
                price_cents: 1000.0,
                available: Some(true),
                tiers: vec![],
            },
            PurchaseOption {
                label: "20-pack".to_string(),
                quantity: 20.0,
                price_cents: 3200.0,
                available: Some(true),
                tiers: vec![PurchaseTier {
                    minimum: 2,
                    price_cents: 2800.0,
                }],
            },
        ];
        // Need 25: 1x 20-pack ($32) + 1x 5-pack ($10) = $42 beats 5x 5-pack ($50) and 2x 20-pack ($56)
        let p25 = optimize_purchase(25.0, &options).unwrap();
        assert_eq!(p25.cost_cents, 4200);
        assert!((p25.quantity - 25.0).abs() < 1e-6);

        // Need 35: 2x 20-pack at tier discount ($28*2 = $56) beats 1x20 + 3x5 ($62)
        let p35 = optimize_purchase(35.0, &options).unwrap();
        assert_eq!(p35.cost_cents, 5600);
        assert!((p35.quantity - 40.0).abs() < 1e-6);
    }

    #[test]
    fn test_search_damerau_levenshtein() {
        assert_eq!(damerau_levenshtein("manifold", "manfold"), 1);
        assert_eq!(damerau_levenshtein("bracket", "brackte"), 1);
        assert_eq!(damerau_levenshtein("gasket", "gasket"), 0);
    }

    #[test]
    fn test_sample_project_full_pipeline_and_stock_event_roundtrip() {
        let dir = unique_temp_dir("sample");
        let mut session = ProjectSession::open_sample_at(&dir).unwrap();

        let ov = session.overview();
        assert!(ov.is_sample);
        assert_eq!(ov.stats.materials_count, 14);
        assert_eq!(ov.stats.plates_count, 2);
        assert_eq!(ov.stats.changes_count, 4);
        assert_eq!(ov.stats.guides_count, 1);
        assert_eq!(ov.stats.drawings_count, 1);
        assert_eq!(ov.stats.fits_count, 3);

        // Cost dashboard exact sample numbers ($184.40 parts + 48 min / $80.00 labor = $264.40)
        let dash = session.cost_dashboard(None, Some(10));
        assert!((dash.parts_total_usd - 184.40).abs() < 0.01);
        assert!((dash.labor_minutes - 48.0).abs() < 0.01);
        assert!((dash.labor_usd - 80.00).abs() < 0.01);
        assert!((dash.unit_cost_usd - 264.40).abs() < 0.01);
        assert_eq!(dash.units.len(), 10);
        assert!(dash.units[0].covered, "Unit 1 must be covered");
        assert!(!dash.units[1].covered, "Unit 2 must be short on PCBA & O-rings");

        // Build plans
        let p1 = session.build_plan(None, 1, None).unwrap();
        assert!(
            matches!(p1.status.as_str(), "covered" | "estimate"),
            "Unit 1 status = {}",
            p1.status
        );
        assert_eq!(p1.max_buildable, Some(1));
        let p2 = session.build_plan(None, 2, None).unwrap();
        assert_eq!(p2.status, "short");

        // Real files materialized on disk: PDFs, cover PNG, and 4 before/after PNGs
        let guides = session.guides();
        assert_eq!(guides.len(), 2);
        for g in &guides {
            let bytes = std::fs::read(&g.absolute_path).unwrap();
            assert!(bytes.starts_with(b"%PDF-1.4"));
            if g.kind == "guide" {
                let cov = std::fs::read(g.cover_path.as_ref().unwrap()).unwrap();
                assert!(cov.starts_with(b"\x89PNG"));
            }
        }
        let changes = session.changes();
        assert_eq!(changes.len(), 4);
        for ch in &changes {
            assert_eq!(ch.views.len(), 1);
            assert!(std::fs::read(&ch.views[0].before_path).unwrap().starts_with(b"\x89PNG"));
            assert!(std::fs::read(&ch.views[0].after_path).unwrap().starts_with(b"\x89PNG"));
        }

        // 3D scene, spatial queries, live fit, render, and playback
        let where_res = session.where_solid(None, "manifold-block").unwrap();
        assert_eq!(where_res.material_id.as_deref(), Some("BVM-0002"));
        let (_fit_raw, fit_item) = session
            .compute_live_fit(None, "manifold-block", "valve-spool", "sliding")
            .unwrap();
        assert_eq!(fit_item.source_kind, "computed");
        let png = session
            .render_png(
                None,
                &RenderOptions {
                    width: 160,
                    height: 120,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let pb = session.load_playback("bvm-bracket-plate").unwrap();
        assert!(!pb.roads.is_empty());

        // Search exact ID, synonym ("pcb" -> Controller PCBA), and typo ("manfold" -> Manifold)
        let s_id = session.search("BVM-0002", 10);
        assert_eq!(s_id.hits[0].material_id.as_deref(), Some("BVM-0002"));
        let s_syn = session.search("pcb", 10);
        assert!(s_syn.hits.iter().any(|h| h.material_id.as_deref() == Some("BVM-0007")));
        let s_typo = session.search("manfold", 10);
        assert!(s_typo.hits.iter().any(|h| h.material_id.as_deref() == Some("BVM-0002")));

        // Stock event atomic write + idempotency + Unit 2 now covered!
        let ev_pcba = StockEventInput {
            id: Some("evt-receipt-pcba-1".to_string()),
            kind: "receipt".to_string(),
            resource: None,
            material: Some("BVM-0007".to_string()),
            finish: None,
            quantity: Some(2.0),
            incoming: None,
            reserved: None,
            estimated: Some(false),
            occurred_at: Some("2026-12-05T12:00:00Z".to_string()),
            note: Some("Received 2 Rev B PCBAs".to_string()),
            output: None,
            inputs: None,
            attended_minutes: None,
            sources: None,
        };
        let r1 = session.record_stock_event(&ev_pcba).unwrap();
        assert!(!r1.duplicate);
        let r1_dup = session.record_stock_event(&ev_pcba).unwrap();
        assert!(r1_dup.duplicate);

        let ev_orings = StockEventInput {
            id: Some("evt-receipt-oring-1".to_string()),
            kind: "receipt".to_string(),
            resource: Some("bvm-oring-012".to_string()),
            material: None,
            finish: None,
            quantity: Some(25.0),
            incoming: None,
            reserved: None,
            estimated: Some(false),
            occurred_at: Some("2026-12-05T12:05:00Z".to_string()),
            note: Some("McMaster 25-pack".to_string()),
            output: None,
            inputs: None,
            attended_minutes: None,
            sources: None,
        };
        session.record_stock_event(&ev_orings).unwrap();

        let p2_after = session.build_plan(None, 2, None).unwrap();
        assert!(
            matches!(p2_after.status.as_str(), "covered" | "estimate"),
            "Unit 2 after receipt status = {}",
            p2_after.status
        );
        assert!(p2_after.max_buildable.unwrap_or(0) >= 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_homesodamachine_golden_numbers_if_present() {
        let Some(raw) = std::env::var_os("BOMCAD_GOLDEN_PROJECT") else {
            return;
        };
        let hsm = PathBuf::from(raw);
        if !hsm.join("hardware/ledger/bom.md").is_file() {
            return;
        }
        let session = ProjectSession::open_folder(&hsm).unwrap();
        let dash = session.cost_dashboard(Some("white"), Some(20));

        assert!(
            (dash.parts_total_usd - 1480.95).abs() < 0.02,
            "parts_total_usd = {}",
            dash.parts_total_usd
        );
        assert_eq!(dash.bom_line_count, 177);
        assert_eq!(dash.categories.len(), 22);
        assert_eq!(dash.unpriced_line_count, 4);

        assert!((dash.labor_minutes - 717.0).abs() < 0.1);
        assert!((dash.labor_usd - 1195.00).abs() < 0.02);
        assert_eq!(dash.labor_op_count, 91);
        assert_eq!(dash.labor_categories.len(), 10);

        assert!((dash.print_hours - 193.2).abs() < 0.1);
        assert!((dash.print_wall_hours - 96.6).abs() < 0.1);
        assert_eq!(dash.printers, 2);
        assert_eq!(dash.units_per_year, 59);
        assert!((dash.turn_days - 5.2).abs() < 0.1);

        assert!((dash.investment_total_usd.unwrap() - 51830.18).abs() < 0.02);

        let rollup_of = |id: &str| -> f64 {
            session
                .material(id)
                .and_then(|m| m.cost)
                .map(|c| c.rollup_total_usd)
                .unwrap_or(0.0)
        };
        assert!(
            (rollup_of("HSM-0340") - 2675.95).abs() < 0.05,
            "HSM-0340 = {}",
            rollup_of("HSM-0340")
        );
        assert!(
            (rollup_of("HSM-0001") - 2324.61).abs() < 0.05,
            "HSM-0001 = {}",
            rollup_of("HSM-0001")
        );
        assert!(
            (rollup_of("HSM-0002") - 133.47).abs() < 0.05,
            "HSM-0002 = {}",
            rollup_of("HSM-0002")
        );
        assert!(
            (rollup_of("HSM-0341") - 202.87).abs() < 0.05,
            "HSM-0341 = {}",
            rollup_of("HSM-0341")
        );
    }
}

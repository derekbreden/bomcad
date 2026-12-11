use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectStats {
    pub parts_count: usize,
    pub materials_count: usize,
    pub plates_count: usize,
    pub changes_count: usize,
    pub guides_count: usize,
    pub drawings_count: usize,
    pub fits_count: usize,
    pub checks_passed: usize,
    pub checks_warn: usize,
    pub checks_fail: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSummary {
    pub key: String,
    pub name: String,
    pub path: String,
    pub format: String,
    pub material_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectOverview {
    pub name: String,
    pub is_sample: bool,
    pub root_path: String,
    pub stats: ProjectStats,
    pub default_model_key: Option<String>,
    pub models_list: Vec<ModelSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentGroupRef {
    pub name: String,
    #[serde(default, alias = "bodyPrefixes")]
    pub body_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialModelRef {
    pub file: String,
    #[serde(rename = "type", default)]
    pub model_type: Option<String>,
    #[serde(default)]
    pub context: bool,
    #[serde(default, alias = "componentGroups")]
    pub component_groups: Vec<ComponentGroupRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialDocRef {
    #[serde(default)]
    pub title: String,
    pub path: String,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialPlacementRef {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub bodies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialBomItem {
    pub material: String,
    #[serde(default)]
    pub quantity: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub bodies: Vec<String>,
    #[serde(default)]
    pub placements: Vec<MaterialPlacementRef>,
    #[serde(default)]
    pub when: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialRelationRef {
    pub material: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub bodies: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhereUsedRef {
    pub material_id: String,
    pub description: String,
    pub path: Vec<String>,
    pub quantity: Option<f64>,
    pub unit: Option<String>,
    pub direct: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialCostElement {
    pub kind: String,
    pub label: String,
    pub section: Option<String>,
    pub usd: Option<f64>,
    pub minutes: Option<f64>,
    pub href: Option<String>,
    pub measure_value: Option<f64>,
    pub measure_unit: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialCostSummary {
    pub direct_usd: f64,
    pub direct_minutes: f64,
    pub rollup_parts_usd: f64,
    pub rollup_labor_usd: f64,
    pub rollup_minutes: f64,
    pub rollup_total_usd: f64,
    pub costed: bool,
    pub elements: Vec<MaterialCostElement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialStockSummary {
    pub status: String,
    pub on_hand: Option<f64>,
    pub available: Option<f64>,
    pub incoming: f64,
    pub reserved: f64,
    pub unit: String,
    pub max_buildable: Option<u32>,
    pub estimated: bool,
    pub as_of: Option<String>,
    pub note: Option<String>,
    pub resource_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialItem {
    pub id: String,
    pub description: String,
    pub short_name: Option<String>,
    pub kind: String,
    pub manufacturer_number: Option<String>,
    pub aliases: Vec<String>,
    /// `"print_plate" | "made_to_order" | "off_the_shelf" | "assembly" | "tooling" | "other"`
    pub acquisition_group: String,
    pub provider: Option<String>,
    pub models: Vec<MaterialModelRef>,
    pub documents: Vec<MaterialDocRef>,
    pub bom_items: Vec<MaterialBomItem>,
    pub relations: Vec<MaterialRelationRef>,
    pub where_used: Vec<WhereUsedRef>,
    pub cost: Option<MaterialCostSummary>,
    pub stock: Option<MaterialStockSummary>,
    pub thumbnail_path: Option<String>,
    pub has_print: bool,
    pub has_fit: bool,
    pub has_drawing: bool,
    pub primary_model_key: Option<String>,
    pub pcb: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblyEntry {
    pub id: String,
    pub label: String,
    pub model_key: String,
    pub material_id: Option<String>,
    pub note: String,
    pub thumbnail_path: Option<String>,
    pub children: Vec<AssemblyEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartsResponse {
    pub roots: Vec<String>,
    pub cost_root: Option<String>,
    pub default_model_key: Option<String>,
    pub materials: Vec<MaterialItem>,
    pub assemblies: Vec<AssemblyEntry>,
    pub models: Vec<ModelSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeMark {
    pub x: f64,
    pub y: f64,
    pub r: Option<f64>,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeView {
    pub name: String,
    pub caption: String,
    pub before: String,
    pub after: String,
    pub before_path: String,
    pub after_path: String,
    pub width: u32,
    pub height: u32,
    pub marks: Vec<ChangeMark>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeEntry {
    pub id: String,
    pub title: String,
    pub lede: String,
    pub date: String,
    pub display_date: String,
    pub commits: Vec<String>,
    pub model_path: Option<String>,
    pub body_markdown: String,
    pub views: Vec<ChangeView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuideDocument {
    pub id: String,
    pub path: String,
    pub absolute_path: String,
    pub title: String,
    pub subtitle: String,
    pub pages: u32,
    /// `"guide" | "drawing"`
    pub kind: String,
    pub cover_path: Option<String>,
    pub bytes: u64,
    pub owner_material_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvestmentRow {
    pub name: String,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostCategoryPart {
    pub name: String,
    pub qty: f64,
    pub countable: bool,
    pub raw_qty: String,
    pub cost_usd: Option<f64>,
    pub sections: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostCategory {
    pub tag: String,
    pub name: String,
    pub sum_usd: f64,
    pub share_pct: f64,
    pub parts: Vec<CostCategoryPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaborRunSpec {
    pub setup_minutes: f64,
    pub run_kind: String,
    pub cap: Option<u32>,
    pub each_minutes: f64,
    pub piece: String,
    pub per_machine: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaborOpRow {
    pub name: String,
    pub cards: String,
    pub minutes: f64,
    pub cost_usd: f64,
    pub run: Option<LaborRunSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaborCategory {
    pub section: u32,
    pub name: String,
    pub minutes: f64,
    pub cost_usd: f64,
    pub ops: Vec<LaborOpRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineProcessRow {
    pub section: String,
    pub name: String,
    pub machine: String,
    pub hours: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitForecastCounts {
    pub stock: usize,
    pub estimate: usize,
    pub incoming: usize,
    pub planned: usize,
    pub short: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitForecastPoint {
    pub unit: u32,
    pub counts: UnitForecastCounts,
    pub total_lines: usize,
    pub extra_parts_usd: f64,
    pub baseline_parts_usd: f64,
    pub unquoted: usize,
    pub unavailable: usize,
    pub ready: bool,
    pub covered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchasePackChoice {
    pub count: u32,
    pub label: String,
    pub quantity: f64,
    pub cost_usd: f64,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortageRow {
    pub resource_id: String,
    pub name: String,
    pub category: String,
    pub supplier: String,
    pub unit: String,
    pub status: String,
    pub needed: f64,
    pub available: Option<f64>,
    pub incoming: f64,
    pub shortfall: Option<f64>,
    pub estimated_cost_usd: Option<f64>,
    pub packages: Vec<PurchasePackChoice>,
    pub uses: Vec<String>,
    pub note: String,
    pub href: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartRollupRow {
    pub material_id: String,
    pub description: String,
    pub kind: String,
    pub parts_usd: f64,
    pub labor_usd: f64,
    pub minutes: f64,
    pub total_usd: f64,
    pub costed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostDashboard {
    pub finish: String,
    pub horizon: u32,
    pub stock_as_of: Option<String>,
    pub checked_at: Option<String>,
    pub tax_rate: f64,
    pub partial: bool,
    pub parts_total_usd: f64,
    pub bom_line_count: usize,
    pub unpriced_line_count: usize,
    pub labor_minutes: f64,
    pub labor_usd: f64,
    pub labor_rate_per_hour: f64,
    pub labor_op_count: usize,
    pub batch_size: Option<u32>,
    pub unit_cost_usd: f64,
    pub recovery_cost_usd: Option<f64>,
    pub print_hours: f64,
    pub print_wall_hours: f64,
    pub printers: u32,
    pub units_per_year: u32,
    pub turn_days: f64,
    pub investment_total_usd: Option<f64>,
    pub investment_rows: Vec<InvestmentRow>,
    pub sale_price_usd: f64,
    pub contribution_usd: f64,
    pub break_even_low: Option<u32>,
    pub break_even_high: Option<u32>,
    pub categories: Vec<CostCategory>,
    pub labor_categories: Vec<LaborCategory>,
    pub machine_processes: Vec<MachineProcessRow>,
    pub units: Vec<UnitForecastPoint>,
    pub shortages_for_horizon: Vec<ShortageRow>,
    pub part_rollups: Vec<PartRollupRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildMaterialRow {
    pub material_id: String,
    pub description: String,
    pub kind: String,
    pub needed: f64,
    pub from_stock: f64,
    pub to_make: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildResourceRow {
    pub resource_id: String,
    pub name: String,
    pub category: String,
    pub unit: String,
    pub needed: f64,
    pub available: Option<f64>,
    pub incoming: f64,
    pub short: Option<f64>,
    pub status: String,
    pub quantity_known: bool,
    pub estimated: bool,
    pub uses: Vec<String>,
    pub note: String,
    pub href: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildGapRow {
    pub material_id: String,
    pub description: String,
    pub quantity: Option<f64>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildPlanResponse {
    pub material_id: String,
    pub material_name: String,
    pub quantity: u32,
    pub finish: String,
    pub max_buildable: Option<u32>,
    pub status: String,
    pub stock_summary: String,
    pub attended_minutes: f64,
    pub print_hours: f64,
    pub materials_required: Vec<BuildMaterialRow>,
    pub resources_required: Vec<BuildResourceRow>,
    pub gaps: Vec<BuildGapRow>,
    pub can_record_stock: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FitDimensionRow {
    pub label: String,
    pub reference: Option<String>,
    pub nominal_mm: Option<f64>,
    pub chosen_mm: f64,
    pub clearance_mm: Option<f64>,
    pub recommended_mm: Option<f64>,
    pub supported: bool,
    pub faces: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FitItem {
    pub id: String,
    pub title: String,
    pub host_material: String,
    pub mate_material: String,
    pub host_name: String,
    pub mate_name: String,
    pub motion: String,
    pub recommended_allowance_mm: f64,
    pub measured_gap_mm: Option<f64>,
    pub status: String,
    pub model_key: Option<String>,
    pub host_solid: Option<String>,
    pub mate_solid: Option<String>,
    pub dimensions: Vec<FitDimensionRow>,
    pub note: String,
    /// `"clearance" | "wago" | "computed"`
    pub source_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub uid: String,
    pub item_type: String,
    pub category: String,
    pub badge: String,
    pub title: String,
    pub subtitle: String,
    pub score: f64,
    pub material_id: Option<String>,
    pub model_key: Option<String>,
    pub target_id: Option<String>,
    pub view: Option<String>,
    pub thumb_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub total: usize,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckFinding {
    pub id: String,
    /// `"pass" | "warn" | "fail"`
    pub severity: String,
    pub category: String,
    pub title: String,
    pub detail: String,
    pub material_id: Option<String>,
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecksReport {
    pub passed: usize,
    pub warnings: usize,
    pub failures: usize,
    pub checks: Vec<CheckFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockCompletionOutput {
    pub material: String,
    pub quantity: u32,
    #[serde(default)]
    pub finish: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockCompletionInput {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub finish: Option<String>,
    pub quantity: f64,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockEventInput {
    #[serde(default)]
    pub id: Option<String>,
    /// `"receipt" | "count" | "completion"`
    pub kind: String,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub finish: Option<String>,
    #[serde(default)]
    pub quantity: Option<f64>,
    #[serde(default)]
    pub incoming: Option<f64>,
    #[serde(default)]
    pub reserved: Option<f64>,
    #[serde(default)]
    pub estimated: Option<bool>,
    #[serde(default, alias = "occurredAt")]
    pub occurred_at: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub output: Option<StockCompletionOutput>,
    #[serde(default)]
    pub inputs: Option<Vec<StockCompletionInput>>,
    #[serde(default, alias = "attendedMinutes")]
    pub attended_minutes: Option<f64>,
    #[serde(default)]
    pub sources: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockEventResult {
    pub event_id: String,
    pub kind: String,
    pub duplicate: bool,
    pub recorded_at: String,
    pub stock_path: String,
    pub summary: String,
}

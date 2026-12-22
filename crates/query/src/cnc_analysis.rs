//! Pure-Rust CNC machinability, volumetric, OBB, bar-stock sizing, and feature analysis
//! over any loaded [`bomcad_scene::Solid`] or [`bomcad_scene::Scene`].
//!
//! Computes:
//! - Exact signed/unsigned mesh volume, watertightness, center of mass, and surface area
//! - Minimum-volume 3D Oriented Bounding Box (OBB) via principal/face-normal projections +
//!   2D convex hull rotating calipers
//! - Standard US imperial bar-stock / plate / round-bar billet sizing with configurable facing,
//!   workholding grip, and saw kerf allowances + Material Removal Volume & MRR %
//! - Cylindrical hole/bore and concave pocket detection on both B-rep faced and unfaced meshes
//! - Estimated 3-axis CNC setups from distinct feature approach axes
//! - Alloy mass lookup (`6061-T6`, `304 SS`, `1018 Steel`, `Delrin`, `Ti-6Al-4V`, `360 Brass`)
//! - Dual `in` / `mm` display units (`DisplayUnits::Mm | In | Dual`)

use bomcad_scene::{Scene, Solid};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub const MM_PER_INCH: f64 = 25.4;
pub const MM2_PER_IN2: f64 = MM_PER_INCH * MM_PER_INCH;
pub const MM3_PER_IN3: f64 = MM_PER_INCH * MM_PER_INCH * MM_PER_INCH;
pub const GRAMS_PER_LB: f64 = 453.592_37;

/// Standard US imperial stock cross-section increments (inches).
const STANDARD_IMPERIAL_SIZES_IN: &[f64] = &[
    0.125, 0.1875, 0.25, 0.3125, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0, 1.125, 1.25, 1.375, 1.5,
    1.625, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5, 4.0, 4.5, 5.0, 5.5, 6.0, 7.0, 8.0, 10.0,
    12.0,
];

/// Display unit preference for CNC and dimensional query outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayUnits {
    #[default]
    Mm,
    In,
    Dual,
}

impl DisplayUnits {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "mm" | "metric" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
                Some(Self::Mm)
            }
            "in" | "inch" | "inches" | "imperial" | "us" => Some(Self::In),
            "dual" | "both" | "in/mm" | "mm/in" => Some(Self::Dual),
            _ => None,
        }
    }

    pub fn format_length_mm(self, mm: f64) -> String {
        let inches = mm / MM_PER_INCH;
        match self {
            Self::Mm => format!("{mm:.3} mm"),
            Self::In => format!("{inches:.4}\""),
            Self::Dual => format!("{inches:.4}\" ({mm:.3} mm)"),
        }
    }

    pub fn format_dims_mm(self, dims: [f64; 3]) -> String {
        let ins = dims.map(|v| v / MM_PER_INCH);
        match self {
            Self::Mm => format!("{:.2} × {:.2} × {:.2} mm", dims[0], dims[1], dims[2]),
            Self::In => format!("{:.3}\" × {:.3}\" × {:.3}\"", ins[0], ins[1], ins[2]),
            Self::Dual => format!(
                "{:.3}\" × {:.3}\" × {:.3}\" ({:.2} × {:.2} × {:.2} mm)",
                ins[0], ins[1], ins[2], dims[0], dims[1], dims[2]
            ),
        }
    }

    pub fn format_volume_mm3(self, mm3: f64) -> String {
        let in3 = mm3 / MM3_PER_IN3;
        match self {
            Self::Mm => format!("{mm3:.1} mm³"),
            Self::In => format!("{in3:.4} in³"),
            Self::Dual => format!("{in3:.4} in³ ({mm3:.1} mm³)"),
        }
    }
}

/// Common CNC machining stock alloys with reference densities and machinability presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlloyKind {
    Aluminum6061T6,
    Aluminum7075T6,
    Aluminum2024T3,
    Stainless304,
    Stainless316L,
    Stainless174Ph,
    Steel1018,
    Steel4140,
    DelrinAcetal,
    Titanium6Al4V,
    Inconel718,
    Brass360,
}

/// Complete machinability preset for a CNC stock alloy.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AlloyPreset {
    pub alloy: AlloyKind,
    pub label: &'static str,
    pub density_g_cm3: f64,
    /// Relative machinability index (`1.0` = 6061-T6 baseline; lower = slower cutting speeds).
    pub machinability_factor: f64,
    /// Material removal rate multiplier relative to 6061-T6 (`1.0`).
    pub mrr_multiplier: f64,
    /// Carbide tool wear multiplier relative to 6061-T6 (`1.0`; higher = faster insert wear).
    pub tool_wear_factor: f64,
}

impl AlloyKind {
    /// Core four shop-floor alloys reported in `alloy_mass_lb`.
    pub const STANDARD_FOUR: [Self; 4] = [
        Self::Aluminum6061T6,
        Self::Stainless304,
        Self::Steel1018,
        Self::DelrinAcetal,
    ];

    pub const ALL: [Self; 12] = [
        Self::Aluminum6061T6,
        Self::Aluminum7075T6,
        Self::Aluminum2024T3,
        Self::Stainless304,
        Self::Stainless316L,
        Self::Stainless174Ph,
        Self::Steel1018,
        Self::Steel4140,
        Self::DelrinAcetal,
        Self::Titanium6Al4V,
        Self::Inconel718,
        Self::Brass360,
    ];

    /// Parses common shop-floor alloy strings (e.g. `"17-4PH"`, `"7075-T6"`, `"316L"`, `"4140"`).
    pub fn parse(text: &str) -> Option<Self> {
        let norm: String = text
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        match norm.as_str() {
            "6061" | "6061t6" | "al6061" | "aluminum6061t6" => Some(Self::Aluminum6061T6),
            "7075" | "7075t6" | "al7075" | "aluminum7075t6" => Some(Self::Aluminum7075T6),
            "2024" | "2024t3" | "al2024" | "aluminum2024t3" => Some(Self::Aluminum2024T3),
            "304" | "304ss" | "ss304" | "stainless304" => Some(Self::Stainless304),
            "316" | "316l" | "316lss" | "ss316l" | "stainless316l" => Some(Self::Stainless316L),
            "174" | "174ph" | "174phss" | "stainless174ph" | "s17400" => {
                Some(Self::Stainless174Ph)
            }
            "1018" | "1018steel" | "steel1018" => Some(Self::Steel1018),
            "4140" | "4140steel" | "4140alloysteel" | "steel4140" | "chromoly4140" => {
                Some(Self::Steel4140)
            }
            "delrin" | "acetal" | "pom" | "delrinacetal" => Some(Self::DelrinAcetal),
            "ti64" | "ti6al4v" | "titanium6al4v" | "grade5ti" => Some(Self::Titanium6Al4V),
            "inconel" | "inconel718" | "in718" | "alloy718" => Some(Self::Inconel718),
            "360" | "360brass" | "brass360" | "c36000" => Some(Self::Brass360),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Aluminum6061T6 => "6061-T6",
            Self::Aluminum7075T6 => "7075-T6",
            Self::Aluminum2024T3 => "2024-T3",
            Self::Stainless304 => "304 SS",
            Self::Stainless316L => "316L SS",
            Self::Stainless174Ph => "17-4PH",
            Self::Steel1018 => "1018 Steel",
            Self::Steel4140 => "4140 Steel",
            Self::DelrinAcetal => "Delrin",
            Self::Titanium6Al4V => "Ti-6Al-4V",
            Self::Inconel718 => "Inconel 718",
            Self::Brass360 => "360 Brass",
        }
    }

    /// Reference density in g/cm³.
    pub const fn density_g_cm3(self) -> f64 {
        match self {
            Self::Aluminum6061T6 => 2.70,
            Self::Aluminum7075T6 => 2.81,
            Self::Aluminum2024T3 => 2.78,
            Self::Stainless304 => 8.00,
            Self::Stainless316L => 8.00,
            Self::Stainless174Ph => 7.75,
            Self::Steel1018 => 7.87,
            Self::Steel4140 => 7.85,
            Self::DelrinAcetal => 1.41,
            Self::Titanium6Al4V => 4.43,
            Self::Inconel718 => 8.19,
            Self::Brass360 => 8.49,
        }
    }

    /// Relative machinability factor (`1.0` = `6061-T6` aluminum reference).
    pub const fn machinability_factor(self) -> f64 {
        match self {
            Self::Aluminum6061T6 => 1.00,
            Self::Aluminum7075T6 => 0.90,
            Self::Aluminum2024T3 => 0.92,
            Self::Stainless304 => 0.45,
            Self::Stainless316L => 0.38,
            Self::Stainless174Ph => 0.42,
            Self::Steel1018 => 0.72,
            Self::Steel4140 => 0.58,
            Self::DelrinAcetal => 1.35,
            Self::Titanium6Al4V => 0.25,
            Self::Inconel718 => 0.15,
            Self::Brass360 => 1.25,
        }
    }

    /// Material Removal Rate (MRR) multiplier relative to `6061-T6` (`1.0`).
    pub const fn mrr_multiplier(self) -> f64 {
        match self {
            Self::Aluminum6061T6 => 1.00,
            Self::Aluminum7075T6 => 0.95,
            Self::Aluminum2024T3 => 0.95,
            Self::Stainless304 => 0.40,
            Self::Stainless316L => 0.35,
            Self::Stainless174Ph => 0.40,
            Self::Steel1018 => 0.65,
            Self::Steel4140 => 0.55,
            Self::DelrinAcetal => 1.40,
            Self::Titanium6Al4V => 0.22,
            Self::Inconel718 => 0.14,
            Self::Brass360 => 1.20,
        }
    }

    /// Carbide cutting-tool wear multiplier relative to `6061-T6` (`1.0`).
    pub const fn tool_wear_factor(self) -> f64 {
        match self {
            Self::Aluminum6061T6 => 1.00,
            Self::Aluminum7075T6 => 1.10,
            Self::Aluminum2024T3 => 1.05,
            Self::Stainless304 => 2.20,
            Self::Stainless316L => 2.50,
            Self::Stainless174Ph => 2.30,
            Self::Steel1018 => 1.35,
            Self::Steel4140 => 1.60,
            Self::DelrinAcetal => 0.50,
            Self::Titanium6Al4V => 3.50,
            Self::Inconel718 => 4.50,
            Self::Brass360 => 0.80,
        }
    }

    pub const fn preset(self) -> AlloyPreset {
        AlloyPreset {
            alloy: self,
            label: self.label(),
            density_g_cm3: self.density_g_cm3(),
            machinability_factor: self.machinability_factor(),
            mrr_multiplier: self.mrr_multiplier(),
            tool_wear_factor: self.tool_wear_factor(),
        }
    }

    /// Reference density in lb/in³.
    pub fn density_lb_in3(self) -> f64 {
        self.density_g_cm3() * (MM3_PER_IN3 / 1000.0) / GRAMS_PER_LB
    }

    /// Mass in kg for a volume in mm³.
    pub fn mass_kg(self, volume_mm3: f64) -> f64 {
        (volume_mm3 / 1000.0) * self.density_g_cm3() / 1000.0
    }

    /// Mass in lb for a volume in mm³.
    pub fn mass_lb(self, volume_mm3: f64) -> f64 {
        (volume_mm3 / 1000.0) * self.density_g_cm3() / GRAMS_PER_LB
    }
}

fn default_one_f64() -> f64 {
    1.0
}

/// Mass & machinability estimate for one alloy comparing finished part vs raw billet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlloyMassEstimate {
    pub alloy: AlloyKind,
    pub label: String,
    pub density_g_cm3: f64,
    pub density_lb_in3: f64,
    pub part_mass_kg: f64,
    pub part_mass_lb: f64,
    pub billet_mass_kg: f64,
    pub billet_mass_lb: f64,
    pub chips_mass_lb: f64,
    #[serde(default = "default_one_f64")]
    pub machinability_factor: f64,
    #[serde(default = "default_one_f64")]
    pub mrr_multiplier: f64,
    #[serde(default = "default_one_f64")]
    pub tool_wear_factor: f64,
}

/// Facing, saw kerf, and workholding grip allowances for billet sizing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StockAllowances {
    /// Facing / cleanup allowance added per side along X and Y (mm). Default: 1.5875 mm (0.0625").
    pub facing_per_side_mm: f64,
    /// Band saw kerf consumed per cut from a bar (mm). Default: 3.175 mm (0.125").
    pub saw_kerf_mm: f64,
    /// Extra thickness allowance for vise jaw / hat grip on Z (mm). Default: 3.175 mm (0.125").
    pub workholding_grip_mm: f64,
    /// Snap bar cross-section up to standard US imperial stock dimensions. Default: true.
    pub round_to_standard_imperial_stock: bool,
}

impl Default for StockAllowances {
    fn default() -> Self {
        Self {
            facing_per_side_mm: 1.5875,  // 1/16"
            saw_kerf_mm: 3.175,          // 1/8"
            workholding_grip_mm: 3.175,  // 1/8"
            round_to_standard_imperial_stock: true,
        }
    }
}

/// Mass & surface properties computed directly from a triangle mesh.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MeshMassProps {
    pub is_closed: bool,
    pub volume_mm3: f64,
    pub volume_in3: f64,
    pub surface_area_mm2: f64,
    pub surface_area_in2: f64,
    pub centroid_mm: [f64; 3],
}

/// Minimum-volume 3D Oriented Bounding Box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OrientedBoundingBox {
    pub center_mm: [f64; 3],
    /// Orthonormal world-space box axes ordered from longest extent to shortest extent.
    pub axes: [[f64; 3]; 3],
    /// Box dimensions `[L, W, H]` in mm, sorted `L >= W >= H`.
    pub size_mm: [f64; 3],
    /// Box dimensions `[L, W, H]` in inches, sorted `L >= W >= H`.
    pub size_in: [f64; 3],
    pub volume_mm3: f64,
    pub volume_in3: f64,
}

/// Recommended bar-stock cross-section shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarStockProfile {
    RectangularBar,
    SquareBar,
    RoundBar,
    Plate,
}

/// Recommended raw billet / bar-stock purchase sizing and MRR metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecommendedBarStock {
    pub profile: BarStockProfile,
    /// Thickness (shortest bar cross-section dimension), inches.
    pub thickness_in: f64,
    /// Width (second bar cross-section dimension, or OD for round bar), inches.
    pub width_in: f64,
    /// Cut blank length before saw kerf, inches.
    pub cut_length_in: f64,
    /// Saw kerf per cut, inches.
    pub saw_kerf_in: f64,
    /// Total bar length consumed per part (`cut_length_in + saw_kerf_in`), inches.
    pub bar_consumption_in: f64,
    /// Yield of blanks per standard 12-foot (144") bar.
    pub parts_per_12ft_bar: u32,
    /// Raw blank dimensions `[L, W, H]` in mm.
    pub billet_size_mm: [f64; 3],
    /// Raw blank dimensions `[L, W, H]` in inches.
    pub billet_size_in: [f64; 3],
    pub billet_volume_mm3: f64,
    pub billet_volume_in3: f64,
    pub material_removal_mm3: f64,
    pub material_removal_in3: f64,
    /// Percentage of raw billet volume converted to chips: `(billet - part) / billet * 100`.
    pub mrr_pct: f64,
    /// Buy-to-fly ratio: `billet_volume / part_volume`.
    pub buy_to_fly_ratio: f64,
    pub description: String,
}

/// Whether a detected cylindrical hole penetrates completely through the part or terminates inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoleKind {
    Through,
    Blind,
}

/// Detected cylindrical hole/bore feature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedHole {
    pub center_mm: [f64; 3],
    pub axis: [f64; 3],
    pub radius_mm: f64,
    pub diameter_mm: f64,
    pub diameter_in: f64,
    pub depth_mm: f64,
    pub depth_in: f64,
    pub kind: HoleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_callout_hint: Option<String>,
}

/// Detected concave machined pocket feature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedPocket {
    pub floor_center_mm: [f64; 3],
    /// Tool approach normal (pointing out of the pocket floor toward open air).
    pub approach_axis: [f64; 3],
    pub depth_mm: f64,
    pub depth_in: f64,
    pub floor_area_mm2: f64,
    pub width_mm: f64,
    pub length_mm: f64,
}

/// Recommended primary CNC machine architecture derived from geometry & feature axes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedMachineKind {
    #[default]
    Mill3Axis,
    Mill5Axis,
    LatheTurning,
    MillTurn,
}

impl RecommendedMachineKind {
    /// Default reference Haas shop-floor machine model for this machining class.
    pub const fn default_machine_label(self) -> &'static str {
        match self {
            Self::Mill3Axis => "Haas VF-2SS",
            Self::Mill5Axis => "Haas UMC-750",
            Self::LatheTurning => "Haas ST-15",
            Self::MillTurn => "Haas ST-15Y",
        }
    }
}

/// Rotational-symmetry and CNC lathe-turning assessment (Haas ST-15 / ST-15Y vs VF-2SS).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LatheTurningAnalysis {
    /// True when the solid is predominantly coaxial/rotational and suited for CNC lathe turning.
    pub is_rotational: bool,
    /// Fraction `[0.0, 1.0]` of surface area formed by coaxial turned cylinders + axial end faces.
    pub rotational_surface_ratio: f64,
    /// Detected lathe spindle axis (unit vector) when `is_rotational` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spindle_axis: Option<[f64; 3]>,
    pub finished_od_mm: f64,
    pub finished_od_in: f64,
    pub finished_length_mm: f64,
    pub finished_length_in: f64,
    /// Recommended imperial round bar stock OD (in) including facing/clean-up allowance.
    pub recommended_bar_od_in: f64,
    /// Recommended bar cut/feed length (in) including facing + parting allowance.
    pub recommended_cut_length_in: f64,
    /// True if off-axis cross holes or milled flats/pockets require live tooling (`ST-15Y`) or 2nd op.
    pub requires_live_tooling: bool,
    /// Baseline turning cycle estimate (minutes per part in 6061-T6; divide by `alloy.mrr_multiplier()`
    /// for harder alloys such as `17-4PH` or `316L`).
    pub estimated_turning_cycle_minutes: f64,
    pub recommended_machine: RecommendedMachineKind,
    pub recommended_machine_label: String,
}

impl LatheTurningAnalysis {
    /// Scales the baseline turning cycle estimate for a specific [`AlloyKind`].
    pub fn cycle_minutes_for_alloy(&self, alloy: AlloyKind) -> f64 {
        let mrr = alloy.mrr_multiplier().max(0.05);
        // Fixed tool-index / bar-feed overhead (~0.8 min) + alloy-scaled cutting time.
        let fixed = 0.8_f64.min(self.estimated_turning_cycle_minutes * 0.3);
        let cutting = (self.estimated_turning_cycle_minutes - fixed).max(0.0);
        fixed + cutting / mrr
    }
}

/// Actionable CNC Design-for-Manufacturability (DFM) warning surfaced by geometric inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CncDfmWarning {
    pub code: String,
    pub severity: String,
    pub message: String,
}

/// Complete CNC engineering & quoting analysis for one solid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolidCncAnalysis {
    pub name: String,
    pub display_units: DisplayUnits,
    pub is_closed: bool,
    pub triangle_count: usize,
    pub face_count: usize,
    pub aabb_min_mm: [f64; 3],
    pub aabb_max_mm: [f64; 3],
    pub size_mm: [f64; 3],
    pub size_in: [f64; 3],
    pub obb_mm: [f64; 3],
    pub obb_in: [f64; 3],
    pub obb_center_mm: [f64; 3],
    pub obb_axes: [[f64; 3]; 3],
    pub volume_mm3: f64,
    pub volume_in3: f64,
    pub surface_area_mm2: f64,
    pub surface_area_in2: f64,
    pub centroid_mm: [f64; 3],
    pub recommended_bar_stock_in: RecommendedBarStock,
    pub material_removal_mm3: f64,
    pub material_removal_in3: f64,
    pub mrr_pct: f64,
    pub estimated_setups: u32,
    pub setup_approach_axes: Vec<[f64; 3]>,
    pub detected_holes: Vec<DetectedHole>,
    pub detected_pockets: Vec<DetectedPocket>,
    /// Finished part mass in lb for `"6061-T6"`, `"304 SS"`, `"1018 Steel"`, `"Delrin"`.
    pub alloy_mass_lb: BTreeMap<String, f64>,
    pub alloy_estimates: Vec<AlloyMassEstimate>,
    pub formatted_size: String,
    pub formatted_obb: String,
    pub formatted_volume: String,
    /// Recommended primary CNC machine class (`Haas ST-15` lathe vs `Haas VF-2SS` mill).
    #[serde(default)]
    pub recommended_machine: RecommendedMachineKind,
    /// Rotational-symmetry & CNC turning classification with bar OD, cut length, and cycle estimate.
    #[serde(default)]
    pub lathe_turning: LatheTurningAnalysis,
    /// Automated DFM warnings (deep pockets, high aspect-ratio holes, high MRR, multi-setup).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dfm_warnings: Vec<CncDfmWarning>,
}

/// Scene-level CNC analysis summary across all analyzed solids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneCncAnalysis {
    pub digest: String,
    pub display_units: DisplayUnits,
    pub solid_count: usize,
    pub total_volume_mm3: f64,
    pub total_volume_in3: f64,
    pub total_surface_area_mm2: f64,
    pub total_surface_area_in2: f64,
    pub total_material_removal_mm3: f64,
    pub total_holes: usize,
    pub total_pockets: usize,
    pub solids: Vec<SolidCncAnalysis>,
}

// ============================================================================
// Vector Math & Linear Algebra Helpers
// ============================================================================

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn normalize3(a: [f64; 3]) -> Option<[f64; 3]> {
    let l = norm3(a);
    (l > 1e-12 && l.is_finite()).then(|| [a[0] / l, a[1] / l, a[2] / l])
}

fn orthonormal_basis(axis: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let ref_v = if axis[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = normalize3(cross3(axis, ref_v)).unwrap_or([1.0, 0.0, 0.0]);
    let v = cross3(axis, u);
    (u, v)
}

/// Jacobi eigendecomposition of a 3×3 symmetric matrix.
/// Returns `[(eigenvalue, eigenvector); 3]` sorted ascending by eigenvalue.
fn symmetric_eigen3(mut a: [[f64; 3]; 3]) -> [(f64, [f64; 3]); 3] {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..32 {
        let (mut p, mut q, mut max_off) = (0usize, 1usize, a[0][1].abs());
        if a[0][2].abs() > max_off {
            p = 0;
            q = 2;
            max_off = a[0][2].abs();
        }
        if a[1][2].abs() > max_off {
            p = 1;
            q = 2;
            max_off = a[1][2].abs();
        }
        if max_off < 1e-13 {
            break;
        }
        let app = a[p][p];
        let aqq = a[q][q];
        let apq = a[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;
        for k in 0..3 {
            if k != p && k != q {
                let akp = a[k][p];
                let akq = a[k][q];
                a[k][p] = c * akp - s * akq;
                a[p][k] = a[k][p];
                a[k][q] = s * akp + c * akq;
                a[q][k] = a[k][q];
            }
        }
        a[p][p] = c * c * app - 2.0 * s * c * apq + s * s * aqq;
        a[q][q] = s * s * app + 2.0 * s * c * apq + c * c * aqq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;
        for row in &mut v {
            let vp = row[p];
            let vq = row[q];
            row[p] = c * vp - s * vq;
            row[q] = s * vp + c * vq;
        }
    }
    let mut pairs = [
        (a[0][0], normalize3([v[0][0], v[1][0], v[2][0]]).unwrap_or([1.0, 0.0, 0.0])),
        (a[1][1], normalize3([v[0][1], v[1][1], v[2][1]]).unwrap_or([0.0, 1.0, 0.0])),
        (a[2][2], normalize3([v[0][2], v[1][2], v[2][2]]).unwrap_or([0.0, 0.0, 1.0])),
    ];
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    pairs
}

fn weld_key(p: [f32; 3]) -> [u32; 3] {
    p.map(|v| if v == 0.0 { 0 } else { v.to_bits() })
}

// ============================================================================
// 1. Exact Mesh Volume, Surface Area & Closedness
// ============================================================================

/// Computes exact divergence-theorem volume, surface area, centroid, and watertightness.
pub fn mesh_volume_and_area(solid: &Solid) -> MeshMassProps {
    let mut signed_vol6 = 0.0f64;
    let mut surface_area = 0.0f64;
    let mut centroid_accum = [0.0f64; 3];

    let mut welded: HashMap<[u32; 3], u32> = HashMap::with_capacity(solid.positions.len());
    let weld: Vec<u32> = solid
        .positions
        .iter()
        .map(|&p| {
            let next = welded.len() as u32;
            *welded.entry(weld_key(p)).or_insert(next)
        })
        .collect();
    let mut edge_counts: HashMap<(u32, u32), u32> = HashMap::with_capacity(solid.indices.len());

    for tri in solid.indices.chunks_exact(3) {
        let [i0, i1, i2] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if i0 >= solid.positions.len() || i1 >= solid.positions.len() || i2 >= solid.positions.len() {
            continue;
        }
        let a = solid.positions[i0].map(f64::from);
        let b = solid.positions[i1].map(f64::from);
        let c = solid.positions[i2].map(f64::from);

        let tet_vol6 = dot3(a, cross3(b, c));
        signed_vol6 += tet_vol6;
        for k in 0..3 {
            centroid_accum[k] += tet_vol6 * 0.25 * (a[k] + b[k] + c[k]);
        }

        let n = cross3(sub3(b, a), sub3(c, a));
        surface_area += 0.5 * norm3(n);

        let w = [weld[i0], weld[i1], weld[i2]];
        for e in 0..3 {
            let u = w[e];
            let v = w[(e + 1) % 3];
            if u != v {
                *edge_counts.entry((u.min(v), u.max(v))).or_insert(0) += 1;
            }
        }
    }

    let is_closed = !edge_counts.is_empty() && edge_counts.values().all(|&c| c == 2);
    let volume_mm3 = (signed_vol6 / 6.0).abs();
    let centroid_mm = if signed_vol6.abs() > 1e-12 {
        scale3(centroid_accum, 1.0 / signed_vol6)
    } else if let Some([lo, hi]) = solid.bounds() {
        scale3(add3(lo, hi), 0.5)
    } else {
        [0.0; 3]
    };

    MeshMassProps {
        is_closed,
        volume_mm3,
        volume_in3: volume_mm3 / MM3_PER_IN3,
        surface_area_mm2: surface_area,
        surface_area_in2: surface_area / MM2_PER_IN2,
        centroid_mm,
    }
}

// ============================================================================
// 2. Minimum-Volume 3D Oriented Bounding Box (OBB)
// ============================================================================

fn convex_hull_2d(mut pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    if pts.len() <= 2 {
        return pts;
    }
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    pts.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
    if pts.len() <= 2 {
        return pts;
    }
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut lower = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Computes the minimum-volume 3D Oriented Bounding Box over `solid`'s vertices.
pub fn minimum_volume_obb(solid: &Solid) -> OrientedBoundingBox {
    if solid.positions.is_empty() {
        return OrientedBoundingBox {
            center_mm: [0.0; 3],
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            size_mm: [0.0; 3],
            size_in: [0.0; 3],
            volume_mm3: 0.0,
            volume_in3: 0.0,
        };
    }

    // Deduplicate vertices
    let mut seen: HashSet<[u32; 3]> = HashSet::with_capacity(solid.positions.len());
    let mut pts: Vec<[f64; 3]> = Vec::with_capacity(solid.positions.len());
    for &p in &solid.positions {
        if seen.insert(weld_key(p)) {
            pts.push(p.map(f64::from));
        }
    }

    // Gather candidate primary axes: world axes + PCA eigenvectors + top area-weighted face normals
    let mut candidate_axes: Vec<[f64; 3]> = vec![
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
    ];

    // PCA eigenvectors
    let n = pts.len() as f64;
    let mut mean = [0.0; 3];
    for p in &pts {
        for k in 0..3 {
            mean[k] += p[k];
        }
    }
    mean = scale3(mean, 1.0 / n.max(1.0));
    let mut cov = [[0.0; 3]; 3];
    for p in &pts {
        let d = sub3(*p, mean);
        for r in 0..3 {
            for c in 0..3 {
                cov[r][c] += d[r] * d[c];
            }
        }
    }
    for (_, evec) in symmetric_eigen3(cov) {
        candidate_axes.push(evec);
    }

    // Cluster triangle normals weighted by area to pick up exact rotated CAD faces
    let mut normal_bins: Vec<([f64; 3], f64)> = Vec::new();
    for tri in solid.indices.chunks_exact(3) {
        let [i0, i1, i2] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if i0 >= solid.positions.len() || i1 >= solid.positions.len() || i2 >= solid.positions.len() {
            continue;
        }
        let a = solid.positions[i0].map(f64::from);
        let b = solid.positions[i1].map(f64::from);
        let c = solid.positions[i2].map(f64::from);
        let cr = cross3(sub3(b, a), sub3(c, a));
        let area = 0.5 * norm3(cr);
        if area <= 1e-10 {
            continue;
        }
        let Some(mut dir) = normalize3(cr) else { continue };
        // Canonical hemisphere sign
        if dir[0] < -1e-6
            || (dir[0].abs() <= 1e-6 && dir[1] < -1e-6)
            || (dir[0].abs() <= 1e-6 && dir[1].abs() <= 1e-6 && dir[2] < 0.0)
        {
            dir = scale3(dir, -1.0);
        }
        if let Some(bin) = normal_bins.iter_mut().find(|(d, _)| dot3(*d, dir).abs() > 0.9985) {
            bin.1 += area;
        } else if normal_bins.len() < 128 {
            normal_bins.push((dir, area));
        }
    }
    normal_bins.sort_by(|x, y| y.1.total_cmp(&x.1));
    for (dir, _) in normal_bins.into_iter().take(18) {
        candidate_axes.push(dir);
    }

    // Deduplicate candidate axes (within ~0.5°)
    let mut unique_axes: Vec<[f64; 3]> = Vec::new();
    for raw in candidate_axes {
        let Some(axis) = normalize3(raw) else { continue };
        if !unique_axes.iter().any(|existing| dot3(*existing, axis).abs() > 0.99995) {
            unique_axes.push(axis);
        }
    }

    let mut best_vol = f64::INFINITY;
    let mut best_axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut best_mins = [0.0; 3];
    let mut best_maxs = [0.0; 3];

    for axis_w in unique_axes {
        let (basis_u, basis_v) = orthonormal_basis(axis_w);
        let mut min_w = f64::INFINITY;
        let mut max_w = f64::NEG_INFINITY;
        let mut proj_2d = Vec::with_capacity(pts.len());
        for &p in &pts {
            let pw = dot3(p, axis_w);
            if pw < min_w {
                min_w = pw;
            }
            if pw > max_w {
                max_w = pw;
            }
            proj_2d.push([dot3(p, basis_u), dot3(p, basis_v)]);
        }
        let span_w = (max_w - min_w).max(0.0);
        let hull = convex_hull_2d(proj_2d);
        if hull.is_empty() {
            continue;
        }

        // Test every edge orientation of the 2D convex hull (exact minimum-area 2D bounding box)
        let mut edge_dirs: Vec<[f64; 2]> = vec![[1.0, 0.0]];
        if hull.len() >= 2 {
            for i in 0..hull.len() {
                let a = hull[i];
                let b = hull[(i + 1) % hull.len()];
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let l = dx.hypot(dy);
                if l > 1e-12 {
                    edge_dirs.push([dx / l, dy / l]);
                }
            }
        }

        for [ex, ey] in edge_dirs {
            let fx = -ey;
            let fy = ex;
            let (mut min_e, mut max_e) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_f, mut max_f) = (f64::INFINITY, f64::NEG_INFINITY);
            for &[hx, hy] in &hull {
                let pe = hx * ex + hy * ey;
                let pf = hx * fx + hy * fy;
                if pe < min_e {
                    min_e = pe;
                }
                if pe > max_e {
                    max_e = pe;
                }
                if pf < min_f {
                    min_f = pf;
                }
                if pf > max_f {
                    max_f = pf;
                }
            }
            let span_e = (max_e - min_e).max(0.0);
            let span_f = (max_f - min_f).max(0.0);
            let vol = span_w * span_e * span_f;
            if vol < best_vol - 1e-9 {
                best_vol = vol;
                let world_e = add3(scale3(basis_u, ex), scale3(basis_v, ey));
                let world_f = add3(scale3(basis_u, fx), scale3(basis_v, fy));
                best_axes = [world_e, world_f, axis_w];
                best_mins = [min_e, min_f, min_w];
                best_maxs = [max_e, max_f, max_w];
            }
        }
    }

    // Reorder axes descending by extent (L >= W >= H)
    let mut order = [0usize, 1, 2];
    let raw_spans = [
        (best_maxs[0] - best_mins[0]).max(0.0),
        (best_maxs[1] - best_mins[1]).max(0.0),
        (best_maxs[2] - best_mins[2]).max(0.0),
    ];
    order.sort_by(|&a, &b| raw_spans[b].total_cmp(&raw_spans[a]));

    let axes = [best_axes[order[0]], best_axes[order[1]], best_axes[order[2]]];
    let size_mm = [raw_spans[order[0]], raw_spans[order[1]], raw_spans[order[2]]];
    let size_in = size_mm.map(|v| v / MM_PER_INCH);

    // Compute world-space center
    let mut center_mm = [0.0; 3];
    for idx in 0..3 {
        let mid = 0.5 * (best_mins[idx] + best_maxs[idx]);
        center_mm = add3(center_mm, scale3(best_axes[idx], mid));
    }

    let volume_mm3 = size_mm[0] * size_mm[1] * size_mm[2];
    OrientedBoundingBox {
        center_mm,
        axes,
        size_mm,
        size_in,
        volume_mm3,
        volume_in3: volume_mm3 / MM3_PER_IN3,
    }
}

// ============================================================================
// 3. Bar-Stock Billet Sizing & Material Removal Volume (MRR)
// ============================================================================

fn snap_imperial_stock(required_in: f64) -> f64 {
    for &sz in STANDARD_IMPERIAL_SIZES_IN {
        if sz + 1e-6 >= required_in {
            return sz;
        }
    }
    // Above 12", snap up to the next 0.5" increment
    (required_in * 2.0).ceil() / 2.0
}

fn round_up_eighth_in(required_in: f64) -> f64 {
    (required_in * 8.0 - 1e-6).ceil().max(1.0) / 8.0
}

/// Computes recommended raw bar-stock / billet dimensions, saw kerf consumption, and MRR %.
pub fn recommend_bar_stock(
    obb: &OrientedBoundingBox,
    part_volume_mm3: f64,
    allowances: &StockAllowances,
    is_predominantly_cylindrical: bool,
) -> RecommendedBarStock {
    let [len_mm, wid_mm, thk_mm] = obb.size_mm;
    let req_len_in = (len_mm + 2.0 * allowances.facing_per_side_mm) / MM_PER_INCH;
    let req_wid_in = (wid_mm + 2.0 * allowances.facing_per_side_mm) / MM_PER_INCH;
    let req_thk_in =
        (thk_mm + 2.0 * allowances.facing_per_side_mm + allowances.workholding_grip_mm) / MM_PER_INCH;
    let saw_kerf_in = allowances.saw_kerf_mm / MM_PER_INCH;

    let (profile, thickness_in, width_in, cut_length_in, billet_vol_in3) =
        if is_predominantly_cylindrical && wid_mm > 0.0 && (wid_mm - thk_mm).abs() / wid_mm <= 0.08
        {
            let req_dia_in = (wid_mm.max(thk_mm) + 2.0 * allowances.facing_per_side_mm) / MM_PER_INCH;
            let dia_in = if allowances.round_to_standard_imperial_stock {
                snap_imperial_stock(req_dia_in)
            } else {
                req_dia_in
            };
            let cut_in = if allowances.round_to_standard_imperial_stock {
                round_up_eighth_in(req_len_in)
            } else {
                req_len_in
            };
            let vol = std::f64::consts::PI * (0.5 * dia_in).powi(2) * cut_in;
            (BarStockProfile::RoundBar, dia_in, dia_in, cut_in, vol)
        } else {
            let thk_in = if allowances.round_to_standard_imperial_stock {
                snap_imperial_stock(req_thk_in)
            } else {
                req_thk_in
            };
            let wid_in = if allowances.round_to_standard_imperial_stock {
                snap_imperial_stock(req_wid_in)
            } else {
                req_wid_in
            };
            let cut_in = if allowances.round_to_standard_imperial_stock {
                round_up_eighth_in(req_len_in)
            } else {
                req_len_in
            };
            let profile = if (thk_in - wid_in).abs() < 1e-6 {
                BarStockProfile::SquareBar
            } else if wid_in >= 6.0 && thk_in <= 1.5 {
                BarStockProfile::Plate
            } else {
                BarStockProfile::RectangularBar
            };
            let vol = thk_in * wid_in * cut_in;
            (profile, thk_in, wid_in, cut_in, vol)
        };

    let bar_consumption_in = cut_length_in + saw_kerf_in;
    let parts_per_12ft_bar = if bar_consumption_in > 1e-6 {
        (144.0 / bar_consumption_in).floor().max(1.0) as u32
    } else {
        0
    };

    let billet_size_in = [cut_length_in, width_in, thickness_in];
    let billet_size_mm = billet_size_in.map(|v| v * MM_PER_INCH);
    let billet_volume_mm3 = billet_vol_in3 * MM3_PER_IN3;
    let material_removal_mm3 = (billet_volume_mm3 - part_volume_mm3).max(0.0);
    let material_removal_in3 = material_removal_mm3 / MM3_PER_IN3;
    let mrr_pct = if billet_volume_mm3 > 1e-9 {
        (material_removal_mm3 / billet_volume_mm3 * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let buy_to_fly_ratio = if part_volume_mm3 > 1e-9 {
        billet_volume_mm3 / part_volume_mm3
    } else {
        1.0
    };

    let description = match profile {
        BarStockProfile::RoundBar => format!(
            "Ø{width_in:.3}\" round bar, cut {cut_length_in:.3}\" (+{saw_kerf_in:.3}\" kerf, {parts_per_12ft_bar}/12ft bar)"
        ),
        BarStockProfile::SquareBar => format!(
            "{thickness_in:.3}\" × {width_in:.3}\" square bar, cut {cut_length_in:.3}\" (+{saw_kerf_in:.3}\" kerf, {parts_per_12ft_bar}/12ft bar)"
        ),
        BarStockProfile::Plate => format!(
            "{thickness_in:.3}\" plate, saw blank {width_in:.3}\" × {cut_length_in:.3}\" (+{saw_kerf_in:.3}\" kerf)"
        ),
        BarStockProfile::RectangularBar => format!(
            "{thickness_in:.3}\" × {width_in:.3}\" flat bar, cut {cut_length_in:.3}\" (+{saw_kerf_in:.3}\" kerf, {parts_per_12ft_bar}/12ft bar)"
        ),
    };

    RecommendedBarStock {
        profile,
        thickness_in,
        width_in,
        cut_length_in,
        saw_kerf_in,
        bar_consumption_in,
        parts_per_12ft_bar,
        billet_size_mm,
        billet_size_in,
        billet_volume_mm3,
        billet_volume_in3: billet_vol_in3,
        material_removal_mm3,
        material_removal_in3,
        mrr_pct,
        buy_to_fly_ratio,
        description,
    }
}

// ============================================================================
// 4. Cylindrical Hole & Concave Pocket Feature Detection
// ============================================================================

/// 2D Kåsa algebraic circle fit. Returns `(cx, cy, radius, max_radial_error)`.
fn fit_circle_2d(pts: &[[f64; 2]]) -> Option<(f64, f64, f64, f64)> {
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f64;
    let (mx, my) = pts
        .iter()
        .fold((0.0, 0.0), |(sx, sy), p| (sx + p[0], sy + p[1]));
    let (mx, my) = (mx / n, my / n);

    let (mut suu, mut suv, mut svv) = (0.0, 0.0, 0.0);
    let (mut suuu, mut svvv, mut suvv, mut svuu) = (0.0, 0.0, 0.0, 0.0);
    for &[x, y] in pts {
        let u = x - mx;
        let v = y - my;
        let u2 = u * u;
        let v_sq = v * v;
        suu += u2;
        suv += u * v;
        svv += v_sq;
        suuu += u2 * u;
        svvv += v_sq * v;
        suvv += u * v_sq;
        svuu += v * u2;
    }
    let det = suu * svv - suv * suv;
    if det.abs() < 1e-12 {
        return None;
    }
    let rhs1 = 0.5 * (suuu + suvv);
    let rhs2 = 0.5 * (svvv + svuu);
    let uc = (rhs1 * svv - rhs2 * suv) / det;
    let vc = (suu * rhs2 - suv * rhs1) / det;
    let cx = mx + uc;
    let cy = my + vc;

    let mut r_sum = 0.0;
    for &[x, y] in pts {
        r_sum += (x - cx).hypot(y - cy);
    }
    let r = r_sum / n;
    if !r.is_finite() || r <= 0.1 {
        return None;
    }
    let mut max_err = 0.0f64;
    for &[x, y] in pts {
        max_err = max_err.max(((x - cx).hypot(y - cy) - r).abs());
    }
    Some((cx, cy, r, max_err))
}

struct PatchGeometry {
    triangles: Vec<usize>,
}

/// Partition solid triangles into faces: uses B-rep `solid.faces` when available, else clusters
/// adjacent smooth/planar triangles over shared welded edges (works on raw STL/unfaced meshes!).
fn surface_patches(solid: &Solid, tri_normals: &[[f64; 3]]) -> Vec<PatchGeometry> {
    if !solid.faces.is_empty() {
        return solid
            .faces
            .iter()
            .map(|&[first, last]| PatchGeometry {
                triangles: (first as usize..=last as usize).collect(),
            })
            .collect();
    }

    let tri_count = solid.triangle_count();
    let mut welded: HashMap<[u32; 3], u32> = HashMap::with_capacity(solid.positions.len());
    let weld: Vec<u32> = solid
        .positions
        .iter()
        .map(|&p| {
            let next = welded.len() as u32;
            *welded.entry(weld_key(p)).or_insert(next)
        })
        .collect();

    let mut edge_tris: HashMap<(u32, u32), Vec<usize>> = HashMap::with_capacity(tri_count * 2);
    for t in 0..tri_count {
        let base = t * 3;
        let w = [
            weld[solid.indices[base] as usize],
            weld[solid.indices[base + 1] as usize],
            weld[solid.indices[base + 2] as usize],
        ];
        for e in 0..3 {
            let u = w[e];
            let v = w[(e + 1) % 3];
            if u != v {
                edge_tris.entry((u.min(v), u.max(v))).or_default().push(t);
            }
        }
    }

    let mut neighbors: Vec<Vec<usize>> = vec![Vec::new(); tri_count];
    for sharing in edge_tris.values() {
        if sharing.len() == 2 {
            let (a, b) = (sharing[0], sharing[1]);
            neighbors[a].push(b);
            neighbors[b].push(a);
        }
    }

    // Two-stage segmentation: first planar patches (normal dot >= 0.999), then smooth curved patches (dot >= cos(35°)).
    let mut visited = vec![false; tri_count];
    let mut patches = Vec::new();
    let smooth_cos = 35.0_f64.to_radians().cos();

    for t in 0..tri_count {
        if visited[t] || norm3(tri_normals[t]) < 0.5 {
            continue;
        }
        // Check if this triangle is part of a planar face or a curved surface
        let has_smooth_curved_neighbor = neighbors[t].iter().any(|&nb| {
            let d = dot3(tri_normals[t], tri_normals[nb]);
            d < 0.999 && d >= smooth_cos
        });

        let mut patch = Vec::new();
        let mut queue = VecDeque::new();
        visited[t] = true;
        queue.push_back(t);

        while let Some(cur) = queue.pop_front() {
            patch.push(cur);
            for &nb in &neighbors[cur] {
                if visited[nb] || norm3(tri_normals[nb]) < 0.5 {
                    continue;
                }
                let d = dot3(tri_normals[cur], tri_normals[nb]);
                let accept = if has_smooth_curved_neighbor {
                    // Curved region: grow across smooth facets without crossing sharp 35°+ creases
                    // and don't swallow large flat caps
                    d >= smooth_cos
                } else {
                    // Planar region: grow strictly across coplanar facets
                    d >= 0.999
                };
                if accept {
                    visited[nb] = true;
                    queue.push_back(nb);
                }
            }
        }
        patches.push(PatchGeometry { triangles: patch });
    }
    patches
}

fn callout_hint_for_diameter_mm(dia_mm: f64) -> Option<String> {
    const TABLE: &[(f64, &str)] = &[
        (2.5, "M3 tap drill"),
        (3.4, "M3 clearance"),
        (3.3, "M4 tap drill"),
        (4.2, "M5 tap drill"),
        (4.5, "M4 clearance"),
        (5.0, "M6 tap drill"),
        (5.5, "M5 clearance"),
        (6.35, "1/4\" nominal"),
        (6.53, "1/4-20 clearance (F drill)"),
        (6.6, "M6 clearance"),
        (6.8, "M8 tap drill"),
        (8.5, "M10 tap drill"),
        (9.0, "M8 clearance"),
        (9.525, "3/8\" nominal"),
        (11.0, "M10 clearance"),
        (12.7, "1/2\" nominal"),
    ];
    let mut best: Option<(f64, &str)> = None;
    for &(nom, label) in TABLE {
        let err = (dia_mm - nom).abs();
        if err <= 0.15 && best.is_none_or(|(b, _)| err < b) {
            best = Some((err, label));
        }
    }
    best.map(|(_, label)| label.to_string())
}

struct RawCylinder {
    axis: [f64; 3],
    center_mm: [f64; 3],
    radius_mm: f64,
    z_min: f64,
    z_max: f64,
    arc_span_rad: f64,
    is_concave: bool,
    area_mm2: f64,
}

struct FeatureDetectionResult {
    holes: Vec<DetectedHole>,
    pockets: Vec<DetectedPocket>,
    is_predominantly_cylindrical: bool,
    convex_cylinders: Vec<RawCylinder>,
    planar_patches: Vec<([f64; 3], f64)>,
    total_area: f64,
    all_pts: Vec<[f64; 3]>,
}

fn detect_features(solid: &Solid, obb: &OrientedBoundingBox) -> FeatureDetectionResult {
    let tri_count = solid.triangle_count();
    let mut tri_normals = vec![[0.0; 3]; tri_count];
    let mut tri_areas = vec![0.0; tri_count];
    let mut total_area = 0.0;

    for t in 0..tri_count {
        let b = t * 3;
        let a = solid.positions[solid.indices[b] as usize].map(f64::from);
        let p = solid.positions[solid.indices[b + 1] as usize].map(f64::from);
        let c = solid.positions[solid.indices[b + 2] as usize].map(f64::from);
        let cr = cross3(sub3(p, a), sub3(c, a));
        let len = norm3(cr);
        tri_areas[t] = 0.5 * len;
        total_area += tri_areas[t];
        if len > 1e-12 {
            tri_normals[t] = scale3(cr, 1.0 / len);
        }
    }

    let patches = surface_patches(solid, &tri_normals);
    let diag = norm3(obb.size_mm);

    let mut raw_cylinders: Vec<RawCylinder> = Vec::new();
    let mut planar_patches: Vec<([f64; 3], f64)> = Vec::new();
    let mut convex_cyl_area = 0.0;
    let mut detected_pockets: Vec<DetectedPocket> = Vec::new();

    // Also precompute solid vertex projections on OBB axes for pocket/through-hole depth checks
    let all_pts: Vec<[f64; 3]> = solid.positions.iter().map(|p| p.map(f64::from)).collect();

    for patch in &patches {
        if patch.triangles.is_empty() {
            continue;
        }
        let mut avg_n = [0.0; 3];
        let mut patch_area = 0.0;
        for &t in &patch.triangles {
            avg_n = add3(avg_n, scale3(tri_normals[t], tri_areas[t]));
            patch_area += tri_areas[t];
        }
        if patch_area <= 1e-9 {
            continue;
        }

        // Test if planar patch
        let planar_dir = normalize3(avg_n).filter(|&n_hat| {
            patch
                .triangles
                .iter()
                .filter(|&&t| tri_areas[t] > 1e-10)
                .all(|&t| dot3(tri_normals[t], n_hat) >= 0.998)
        });
        if let Some(n_hat) = planar_dir {
            planar_patches.push((n_hat, patch_area));
        }

        if let Some(n_hat) = planar_dir {
            // Check if this planar face is a concave interior pocket floor:
            // Its plane coordinate along `n_hat` must sit strictly BELOW the solid's max extent
            // along `n_hat` (i.e. recessed inside the part by >= 0.5 mm), and have meaningful area.
            let mut sum_p = [0.0; 3];
            let mut sum_w = 0.0;
            let (u, v) = orthonormal_basis(n_hat);
            let (mut min_u, mut max_u) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_v, mut max_v) = (f64::INFINITY, f64::NEG_INFINITY);
            for &t in &patch.triangles {
                let w = tri_areas[t];
                let base = t * 3;
                let mut tc = [0.0; 3];
                for k in 0..3 {
                    let pt = solid.positions[solid.indices[base + k] as usize].map(f64::from);
                    tc = add3(tc, pt);
                    let pu = dot3(pt, u);
                    let pv = dot3(pt, v);
                    min_u = min_u.min(pu);
                    max_u = max_u.max(pu);
                    min_v = min_v.min(pv);
                    max_v = max_v.max(pv);
                }
                sum_p = add3(sum_p, scale3(tc, w / 3.0));
                sum_w += w;
            }
            if sum_w > 1e-6 {
                let floor_center = scale3(sum_p, 1.0 / sum_w);
                let floor_h = dot3(floor_center, n_hat);
                // Measure max solid coordinate along n_hat OVER the 2D footprint of this face (plus small margin)
                let margin = 2.0;
                let mut max_surrounding_h = floor_h;
                for &pt in &all_pts {
                    let pu = dot3(pt, u);
                    let pv = dot3(pt, v);
                    if pu >= min_u - margin
                        && pu <= max_u + margin
                        && pv >= min_v - margin
                        && pv <= max_v + margin
                    {
                        max_surrounding_h = max_surrounding_h.max(dot3(pt, n_hat));
                    }
                }
                let depth_mm = max_surrounding_h - floor_h;
                let w_mm = (max_u - min_u).max(0.0);
                let l_mm = (max_v - min_v).max(0.0);
                // A pocket floor is recessed >= 0.5 mm and spans at least 3×3 mm (or >= 10 mm²).
                // Exclude blind-hole circular bottoms if radius is small (handled by holes or both).
                if depth_mm >= 0.5 && patch_area >= 12.0 && w_mm.min(l_mm) >= 2.5 {
                    // Verify there are actually vertical wall vertices near the perimeter rising above floor_h
                    let raised_perimeter = all_pts
                        .iter()
                        .filter(|&&pt| {
                            let pu = dot3(pt, u);
                            let pv = dot3(pt, v);
                            let ph = dot3(pt, n_hat);
                            ph > floor_h + 0.4
                                && pu >= min_u - 1.5
                                && pu <= max_u + 1.5
                                && pv >= min_v - 1.5
                                && pv <= max_v + 1.5
                        })
                        .count();
                    if raised_perimeter >= 4 {
                        let (pw, pl) = if w_mm <= l_mm { (w_mm, l_mm) } else { (l_mm, w_mm) };
                        detected_pockets.push(DetectedPocket {
                            floor_center_mm: floor_center,
                            approach_axis: n_hat,
                            depth_mm,
                            depth_in: depth_mm / MM_PER_INCH,
                            floor_area_mm2: patch_area,
                            width_mm: pw,
                            length_mm: pl,
                        });
                    }
                }
            }
            continue;
        }

        // Non-planar patch: test for cylinder via normal covariance smallest eigenvector
        if patch.triangles.len() < 4 {
            continue;
        }
        let mut cov = [[0.0; 3]; 3];
        for &t in &patch.triangles {
            let w = tri_areas[t];
            if w <= 1e-12 {
                continue;
            }
            let n = tri_normals[t];
            for r in 0..3 {
                for c in 0..3 {
                    cov[r][c] += w * n[r] * n[c];
                }
            }
        }
        let eigen = symmetric_eigen3(cov);
        let mut axis = eigen[0].1;
        // Canonical sign for axis
        if axis[2] < -1e-6
            || (axis[2].abs() <= 1e-6 && axis[1] < -1e-6)
            || (axis[2].abs() <= 1e-6 && axis[1].abs() <= 1e-6 && axis[0] < 0.0)
        {
            axis = scale3(axis, -1.0);
        }

        let max_axial_dot = patch
            .triangles
            .iter()
            .filter(|&&t| tri_areas[t] > 1e-10)
            .map(|&t| dot3(tri_normals[t], axis).abs())
            .fold(0.0f64, f64::max);
        if max_axial_dot > 0.07 {
            continue;
        }

        let (u, v) = orthonormal_basis(axis);
        let mut seen_v: HashSet<u32> = HashSet::new();
        let mut pts_2d = Vec::new();
        let mut z_min = f64::INFINITY;
        let mut z_max = f64::NEG_INFINITY;
        for &t in &patch.triangles {
            let base = t * 3;
            for k in 0..3 {
                let vi = solid.indices[base + k];
                if seen_v.insert(vi) {
                    let pt = solid.positions[vi as usize].map(f64::from);
                    pts_2d.push([dot3(pt, u), dot3(pt, v)]);
                    let pz = dot3(pt, axis);
                    z_min = z_min.min(pz);
                    z_max = z_max.max(pz);
                }
            }
        }

        let Some((cx, cy, r, max_err)) = fit_circle_2d(&pts_2d) else {
            continue;
        };
        if r < 0.25 || max_err > (0.12_f64).max(0.035 * r) {
            continue;
        }
        let length = (z_max - z_min).max(0.0);
        if length < 0.2 {
            continue;
        }

        // Measure angular sweep around cylinder axis
        let mut angles: Vec<f64> = pts_2d
            .iter()
            .map(|&[x, y]| (y - cy).atan2(x - cx))
            .collect();
        angles.sort_by(|a, b| a.total_cmp(b));
        let mut max_gap = 0.0f64;
        for i in 0..angles.len() {
            let next = if i + 1 < angles.len() {
                angles[i + 1] - angles[i]
            } else {
                angles[0] + std::f64::consts::TAU - angles[i]
            };
            max_gap = max_gap.max(next);
        }
        let arc_span_rad = (std::f64::consts::TAU - max_gap).clamp(0.0, std::f64::consts::TAU);

        let z_mid = 0.5 * (z_min + z_max);
        let center_mm = add3(
            add3(scale3(u, cx), scale3(v, cy)),
            scale3(axis, z_mid),
        );

        let mut radial_dot_sum = 0.0;
        for &t in &patch.triangles {
            let w = tri_areas[t];
            if w <= 1e-12 {
                continue;
            }
            let base = t * 3;
            let tc = scale3(
                add3(
                    add3(
                        solid.positions[solid.indices[base] as usize].map(f64::from),
                        solid.positions[solid.indices[base + 1] as usize].map(f64::from),
                    ),
                    solid.positions[solid.indices[base + 2] as usize].map(f64::from),
                ),
                1.0 / 3.0,
            );
            let rel = sub3(tc, center_mm);
            let radial = sub3(rel, scale3(axis, dot3(rel, axis)));
            radial_dot_sum += w * dot3(radial, tri_normals[t]);
        }
        let is_concave = radial_dot_sum < 0.0;
        if !is_concave {
            convex_cyl_area += patch_area;
        }
        raw_cylinders.push(RawCylinder {
            axis,
            center_mm,
            radius_mm: r,
            z_min,
            z_max,
            arc_span_rad,
            is_concave,
            area_mm2: patch_area,
        });
    }

    // Separate convex outer cylinders (for lathe turning analysis) from concave bore cylinders.
    let mut convex_cylinders: Vec<RawCylinder> = Vec::new();
    let mut merged: Vec<RawCylinder> = Vec::new();
    for cyl in raw_cylinders {
        if !cyl.is_concave {
            convex_cylinders.push(cyl);
            continue;
        }
        let mut combined = false;
        for existing in &mut merged {
            if dot3(existing.axis, cyl.axis).abs() < 0.995 {
                continue;
            }
            if (existing.radius_mm - cyl.radius_mm).abs() > (0.1_f64).max(0.03 * existing.radius_mm)
            {
                continue;
            }
            // Perpendicular distance between axes
            let delta = sub3(cyl.center_mm, existing.center_mm);
            let perp = sub3(delta, scale3(existing.axis, dot3(delta, existing.axis)));
            if norm3(perp) > (0.15_f64).max(0.05 * existing.radius_mm) {
                continue;
            }
            // Overlapping or touching axial spans
            let overlap = existing.z_max + 0.25 >= cyl.z_min && cyl.z_max + 0.25 >= existing.z_min;
            if !overlap {
                continue;
            }
            existing.z_min = existing.z_min.min(cyl.z_min);
            existing.z_max = existing.z_max.max(cyl.z_max);
            existing.arc_span_rad = (existing.arc_span_rad + cyl.arc_span_rad).min(std::f64::consts::TAU);
            let total_w = existing.area_mm2 + cyl.area_mm2;
            existing.radius_mm =
                (existing.radius_mm * existing.area_mm2 + cyl.radius_mm * cyl.area_mm2) / total_w;
            existing.area_mm2 = total_w;
            let z_mid = 0.5 * (existing.z_min + existing.z_max);
            let cur_z = dot3(existing.center_mm, existing.axis);
            existing.center_mm = add3(existing.center_mm, scale3(existing.axis, z_mid - cur_z));
            combined = true;
            break;
        }
        if !combined {
            merged.push(cyl);
        }
    }

    // Filter out tiny fillet radii (< 180° sweep); keep full/near-full cylindrical holes (>= 220°)
    let mut detected_holes: Vec<DetectedHole> = Vec::new();
    for cyl in merged {
        if cyl.arc_span_rad < 210.0_f64.to_radians() {
            continue;
        }
        let depth_mm = (cyl.z_max - cyl.z_min).max(0.0);
        // Determine Through vs Blind by comparing hole axial span against solid's extent along axis
        let (mut solid_z_min, mut solid_z_max) = (f64::INFINITY, f64::NEG_INFINITY);
        for &pt in &all_pts {
            let pz = dot3(pt, cyl.axis);
            solid_z_min = solid_z_min.min(pz);
            solid_z_max = solid_z_max.max(pz);
        }
        let tol = (0.15_f64).max(0.005 * diag);
        let touches_both_ends =
            (cyl.z_min - solid_z_min).abs() <= tol && (solid_z_max - cyl.z_max).abs() <= tol;
        let kind = if touches_both_ends {
            HoleKind::Through
        } else {
            HoleKind::Blind
        };
        let diameter_mm = cyl.radius_mm * 2.0;
        detected_holes.push(DetectedHole {
            center_mm: cyl.center_mm,
            axis: cyl.axis,
            radius_mm: cyl.radius_mm,
            diameter_mm,
            diameter_in: diameter_mm / MM_PER_INCH,
            depth_mm,
            depth_in: depth_mm / MM_PER_INCH,
            kind,
            standard_callout_hint: callout_hint_for_diameter_mm(diameter_mm),
        });
    }

    // Remove pockets that are actually just circular blind-hole floors
    detected_pockets.retain(|pocket| {
        !detected_holes.iter().any(|hole| {
            dot3(hole.axis, pocket.approach_axis).abs() > 0.98 && {
                let d = sub3(pocket.floor_center_mm, hole.center_mm);
                let perp = sub3(d, scale3(hole.axis, dot3(d, hole.axis)));
                norm3(perp) <= hole.radius_mm * 0.5
                    && pocket.floor_area_mm2 <= std::f64::consts::PI * hole.radius_mm * hole.radius_mm * 1.25
            }
        })
    });

    // Sort deterministically
    detected_holes.sort_by(|a, b| {
        b.diameter_mm
            .total_cmp(&a.diameter_mm)
            .then_with(|| a.center_mm[0].total_cmp(&b.center_mm[0]))
            .then_with(|| a.center_mm[1].total_cmp(&b.center_mm[1]))
    });
    detected_pockets.sort_by(|a, b| b.floor_area_mm2.total_cmp(&a.floor_area_mm2));

    let is_predominantly_cylindrical =
        total_area > 1e-6 && (convex_cyl_area / total_area) >= 0.45;

    FeatureDetectionResult {
        holes: detected_holes,
        pockets: detected_pockets,
        is_predominantly_cylindrical,
        convex_cylinders,
        planar_patches,
        total_area,
        all_pts,
    }
}

/// Evaluates rotational symmetry to classify turned lathe parts (Haas ST-15 / ST-15Y) vs
/// prismatic milled parts (Haas VF-2SS / UMC-750), computing round bar OD, cut length,
/// live-tooling requirement, and turning cycle estimate.
fn analyze_lathe_turning(
    features: &FeatureDetectionResult,
    obb: &OrientedBoundingBox,
    part_volume_mm3: f64,
    estimated_setups: u32,
    allowances: &StockAllowances,
) -> LatheTurningAnalysis {
    let default_mill = if estimated_setups >= 4 {
        RecommendedMachineKind::Mill5Axis
    } else {
        RecommendedMachineKind::Mill3Axis
    };

    if features.convex_cylinders.is_empty() || features.total_area <= 1e-6 {
        return LatheTurningAnalysis {
            is_rotational: false,
            rotational_surface_ratio: 0.0,
            spindle_axis: None,
            finished_od_mm: 0.0,
            finished_od_in: 0.0,
            finished_length_mm: 0.0,
            finished_length_in: 0.0,
            recommended_bar_od_in: 0.0,
            recommended_cut_length_in: 0.0,
            requires_live_tooling: false,
            estimated_turning_cycle_minutes: 0.0,
            recommended_machine: default_mill,
            recommended_machine_label: default_mill.default_machine_label().to_string(),
        };
    }

    // Group convex cylinders by parallel axis direction and pick the cluster with largest outer area.
    let mut clusters: Vec<([f64; 3], f64, Vec<&RawCylinder>)> = Vec::new();
    for cyl in &features.convex_cylinders {
        if let Some(cluster) = clusters
            .iter_mut()
            .find(|(ax, _, _)| dot3(*ax, cyl.axis).abs() >= 0.985)
        {
            cluster.1 += cyl.area_mm2;
            cluster.2.push(cyl);
        } else {
            clusters.push((cyl.axis, cyl.area_mm2, vec![cyl]));
        }
    }
    clusters.sort_by(|a, b| b.1.total_cmp(&a.1));

    let (spindle_axis, convex_area, cluster_cyls) = &clusters[0];
    let spindle_axis = *spindle_axis;

    // Area of planar end caps / turned shoulders perpendicular to the spindle axis.
    let axial_cap_area: f64 = features
        .planar_patches
        .iter()
        .filter(|(n, _)| dot3(*n, spindle_axis).abs() >= 0.985)
        .map(|(_, a)| *a)
        .sum();
    // Include coaxial concave bore area (lathe-bored IDs are rotational surfaces too!).
    let coaxial_bore_area: f64 = features
        .holes
        .iter()
        .filter(|h| dot3(h.axis, spindle_axis).abs() >= 0.985)
        .map(|h| std::f64::consts::PI * h.diameter_mm * h.depth_mm)
        .sum();

    let convex_cyl_ratio = (convex_area / features.total_area).clamp(0.0, 1.0);
    let rotational_surface_ratio =
        ((convex_area + axial_cap_area + coaxial_bore_area) / features.total_area).clamp(0.0, 1.0);

    // Measure radial & axial bounding envelope of all vertices relative to the spindle axis.
    let (u, v) = orthonormal_basis(spindle_axis);
    let mut axis_center_u = 0.0;
    let mut axis_center_v = 0.0;
    let mut weight_sum = 0.0;
    for cyl in cluster_cyls {
        axis_center_u += dot3(cyl.center_mm, u) * cyl.area_mm2;
        axis_center_v += dot3(cyl.center_mm, v) * cyl.area_mm2;
        weight_sum += cyl.area_mm2;
    }
    if weight_sum > 1e-9 {
        axis_center_u /= weight_sum;
        axis_center_v /= weight_sum;
    }

    let (mut z_min, mut z_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut u_min, mut u_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut v_min, mut v_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut max_r = 0.0_f64;
    for &pt in &features.all_pts {
        let pz = dot3(pt, spindle_axis);
        let pu = dot3(pt, u);
        let pv = dot3(pt, v);
        z_min = z_min.min(pz);
        z_max = z_max.max(pz);
        u_min = u_min.min(pu);
        u_max = u_max.max(pu);
        v_min = v_min.min(pv);
        v_max = v_max.max(pv);
        let r = ((pu - axis_center_u).powi(2) + (pv - axis_center_v).powi(2)).sqrt();
        max_r = max_r.max(r);
    }

    let span_u = (u_max - u_min).max(0.0);
    let span_v = (v_max - v_min).max(0.0);
    let max_uv = span_u.max(span_v).max(1e-6);
    let circularity_diff = (span_u - span_v).abs() / max_uv;

    let finished_od_mm = (2.0 * max_r).max(max_uv);
    let finished_od_in = finished_od_mm / MM_PER_INCH;
    let finished_length_mm = (z_max - z_min).max(0.0);
    let finished_length_in = finished_length_mm / MM_PER_INCH;

    let is_rotational =
        convex_cyl_ratio >= 0.30 && rotational_surface_ratio >= 0.65 && circularity_diff <= 0.12;

    if !is_rotational {
        return LatheTurningAnalysis {
            is_rotational: false,
            rotational_surface_ratio,
            spindle_axis: None,
            finished_od_mm: 0.0,
            finished_od_in: 0.0,
            finished_length_mm: 0.0,
            finished_length_in: 0.0,
            recommended_bar_od_in: 0.0,
            recommended_cut_length_in: 0.0,
            requires_live_tooling: false,
            estimated_turning_cycle_minutes: 0.0,
            recommended_machine: default_mill,
            recommended_machine_label: default_mill.default_machine_label().to_string(),
        };
    }

    let req_od_in = (finished_od_mm + 2.0 * allowances.facing_per_side_mm) / MM_PER_INCH;
    let recommended_bar_od_in = if allowances.round_to_standard_imperial_stock {
        snap_imperial_stock(req_od_in)
    } else {
        req_od_in
    };
    let req_len_in =
        (finished_length_mm + 2.0 * allowances.facing_per_side_mm + allowances.saw_kerf_mm)
            / MM_PER_INCH;
    let recommended_cut_length_in = if allowances.round_to_standard_imperial_stock {
        round_up_eighth_in(req_len_in)
    } else {
        req_len_in
    };

    let has_off_axis_hole = features
        .holes
        .iter()
        .any(|h| dot3(h.axis, spindle_axis).abs() < 0.95);
    let has_off_axis_pocket = features
        .pockets
        .iter()
        .any(|p| dot3(p.approach_axis, spindle_axis).abs() < 0.95);
    let requires_live_tooling = has_off_axis_hole || has_off_axis_pocket;

    let recommended_machine = if requires_live_tooling {
        RecommendedMachineKind::MillTurn
    } else {
        RecommendedMachineKind::LatheTurning
    };

    // Estimate 6061-T6 baseline turning cycle time (minutes):
    // - bar feed / face / part-off fixed overhead: 1.0 min
    // - roughing volume removal at ~2.5 in³/min
    // - finish profile pass + axial bore pass scaled by length & diameter
    let bar_vol_in3 =
        std::f64::consts::PI * (0.5 * recommended_bar_od_in).powi(2) * recommended_cut_length_in;
    let removed_in3 = (bar_vol_in3 - part_volume_mm3 / MM3_PER_IN3).max(0.0);
    let roughing_min = removed_in3 / 2.5;
    let finish_min = 0.45 * finished_length_in + 0.15 * finished_od_in;
    let live_tooling_min = if requires_live_tooling { 2.5 } else { 0.0 };
    let _ = obb; // kept for symmetry
    let estimated_turning_cycle_minutes =
        ((1.0 + roughing_min + finish_min + live_tooling_min) * 100.0).round() / 100.0;

    LatheTurningAnalysis {
        is_rotational: true,
        rotational_surface_ratio,
        spindle_axis: Some(spindle_axis),
        finished_od_mm,
        finished_od_in,
        finished_length_mm,
        finished_length_in,
        recommended_bar_od_in,
        recommended_cut_length_in,
        requires_live_tooling,
        estimated_turning_cycle_minutes,
        recommended_machine,
        recommended_machine_label: recommended_machine.default_machine_label().to_string(),
    }
}

fn evaluate_dfm_warnings(
    holes: &[DetectedHole],
    pockets: &[DetectedPocket],
    mrr_pct: f64,
    estimated_setups: u32,
    lathe: &LatheTurningAnalysis,
) -> Vec<CncDfmWarning> {
    let mut warnings = Vec::new();
    for (idx, h) in holes.iter().enumerate() {
        if h.diameter_mm > 0.1 && (h.depth_mm / h.diameter_mm) > 6.0 {
            warnings.push(CncDfmWarning {
                code: "DEEP_HOLE_ASPECT_RATIO".into(),
                severity: "warning".into(),
                message: format!(
                    "Hole #{} Ø{:.2}mm × {:.2}mm deep ({:.1}xD > 6xD) requires peck/parabolic drilling",
                    idx + 1,
                    h.diameter_mm,
                    h.depth_mm,
                    h.depth_mm / h.diameter_mm
                ),
            });
        }
    }
    for (idx, p) in pockets.iter().enumerate() {
        let min_w = p.width_mm.min(p.length_mm);
        if min_w > 0.5 && (p.depth_mm / min_w) > 4.0 {
            warnings.push(CncDfmWarning {
                code: "DEEP_POCKET_REACH".into(),
                severity: "warning".into(),
                message: format!(
                    "Pocket #{} depth {:.2}mm exceeds 4x minimum width ({:.2}mm); chatter/reach risk",
                    idx + 1,
                    p.depth_mm,
                    min_w
                ),
            });
        }
    }
    if mrr_pct > 85.0 {
        warnings.push(CncDfmWarning {
            code: "HIGH_MRR_BUY_TO_FLY".into(),
            severity: "info".into(),
            message: format!(
                "High material removal ({mrr_pct:.1}% chips); verify hog-out roughing & residual stress relief"
            ),
        });
    }
    if !lathe.is_rotational && estimated_setups >= 4 {
        warnings.push(CncDfmWarning {
            code: "MULTI_SETUP_5AXIS_CANDIDATE".into(),
            severity: "info".into(),
            message: format!(
                "{estimated_setups} distinct 3-axis setups detected; consider 5-axis indexing ({})",
                RecommendedMachineKind::Mill5Axis.default_machine_label()
            ),
        });
    }
    warnings
}

/// Estimates distinct 3-axis CNC setups from hole and pocket tool-approach directions.
fn estimate_setups(
    obb: &OrientedBoundingBox,
    holes: &[DetectedHole],
    pockets: &[DetectedPocket],
) -> (u32, Vec<[f64; 3]>) {
    // Primary top machining direction is shortest OBB axis (`obb.axes[2]`), facing +Z where possible.
    let mut primary = obb.axes[2];
    if primary[2] < 0.0 {
        primary = scale3(primary, -1.0);
    }

    // Collect directed tool-approach vectors (opposing directions = separate flips unless through-hole).
    let mut directed_setups: Vec<[f64; 3]> = vec![primary];
    fn push_unique_dir(setups: &mut Vec<[f64; 3]>, dir: [f64; 3]) {
        if let Some(d) = normalize3(dir)
            && !setups.iter().any(|&ex| dot3(ex, d) > 0.95)
        {
            setups.push(d);
        }
    }

    for pocket in pockets {
        push_unique_dir(&mut directed_setups, pocket.approach_axis);
    }

    // For through-holes, either ±axis works: reuse an existing setup axis if parallel; otherwise add one.
    for hole in holes {
        match hole.kind {
            HoleKind::Through => {
                let already_covered = directed_setups
                    .iter()
                    .any(|&ex| dot3(ex, hole.axis).abs() > 0.95);
                if !already_covered {
                    push_unique_dir(&mut directed_setups, hole.axis);
                }
            }
            HoleKind::Blind => {
                // Blind hole approach comes from the open end (farther from solid center along axis)
                let rel = sub3(hole.center_mm, obb.center_mm);
                let dir = if dot3(rel, hole.axis) >= 0.0 {
                    hole.axis
                } else {
                    scale3(hole.axis, -1.0)
                };
                push_unique_dir(&mut directed_setups, dir);
            }
        }
    }

    (directed_setups.len().max(1) as u32, directed_setups)
}

// ============================================================================
// 5. Public Analysis Entry Points
// ============================================================================

/// Runs complete CNC geometric, volumetric, OBB, bar-stock, feature, and alloy analysis on `solid`.
pub fn analyze_solid(
    solid: &Solid,
    display_units: DisplayUnits,
    allowances: &StockAllowances,
) -> SolidCncAnalysis {
    let props = mesh_volume_and_area(solid);
    let obb = minimum_volume_obb(solid);
    let [aabb_min_mm, aabb_max_mm] = solid.bounds().unwrap_or([[0.0; 3]; 2]);
    let size_mm = [
        aabb_max_mm[0] - aabb_min_mm[0],
        aabb_max_mm[1] - aabb_min_mm[1],
        aabb_max_mm[2] - aabb_min_mm[2],
    ];
    let size_in = size_mm.map(|v| v / MM_PER_INCH);

    let features = detect_features(solid, &obb);
    let detected_holes = features.holes.clone();
    let detected_pockets = features.pockets.clone();
    let is_predominantly_cylindrical = features.is_predominantly_cylindrical;
    let (estimated_setups, setup_approach_axes) =
        estimate_setups(&obb, &detected_holes, &detected_pockets);
    let lathe_turning = analyze_lathe_turning(
        &features,
        &obb,
        props.volume_mm3,
        estimated_setups,
        allowances,
    );
    let recommended_bar_stock_in = recommend_bar_stock(
        &obb,
        props.volume_mm3,
        allowances,
        is_predominantly_cylindrical || lathe_turning.is_rotational,
    );
    let dfm_warnings = evaluate_dfm_warnings(
        &detected_holes,
        &detected_pockets,
        recommended_bar_stock_in.mrr_pct,
        estimated_setups,
        &lathe_turning,
    );
    let recommended_machine = lathe_turning.recommended_machine;

    let mut alloy_mass_lb = BTreeMap::new();
    for alloy in AlloyKind::STANDARD_FOUR {
        alloy_mass_lb.insert(alloy.label().to_string(), alloy.mass_lb(props.volume_mm3));
    }
    let alloy_estimates: Vec<AlloyMassEstimate> = AlloyKind::ALL
        .iter()
        .map(|&alloy| {
            let part_mass_kg = alloy.mass_kg(props.volume_mm3);
            let part_mass_lb = alloy.mass_lb(props.volume_mm3);
            let billet_mass_kg = alloy.mass_kg(recommended_bar_stock_in.billet_volume_mm3);
            let billet_mass_lb = alloy.mass_lb(recommended_bar_stock_in.billet_volume_mm3);
            AlloyMassEstimate {
                alloy,
                label: alloy.label().to_string(),
                density_g_cm3: alloy.density_g_cm3(),
                density_lb_in3: alloy.density_lb_in3(),
                part_mass_kg,
                part_mass_lb,
                billet_mass_kg,
                billet_mass_lb,
                chips_mass_lb: (billet_mass_lb - part_mass_lb).max(0.0),
                machinability_factor: alloy.machinability_factor(),
                mrr_multiplier: alloy.mrr_multiplier(),
                tool_wear_factor: alloy.tool_wear_factor(),
            }
        })
        .collect();

    let material_removal_mm3 = recommended_bar_stock_in.material_removal_mm3;
    let material_removal_in3 = recommended_bar_stock_in.material_removal_in3;
    let mrr_pct = recommended_bar_stock_in.mrr_pct;

    SolidCncAnalysis {
        name: solid.name.clone(),
        display_units,
        is_closed: props.is_closed,
        triangle_count: solid.triangle_count(),
        face_count: solid.faces.len(),
        aabb_min_mm,
        aabb_max_mm,
        size_mm,
        size_in,
        obb_mm: obb.size_mm,
        obb_in: obb.size_in,
        obb_center_mm: obb.center_mm,
        obb_axes: obb.axes,
        volume_mm3: props.volume_mm3,
        volume_in3: props.volume_in3,
        surface_area_mm2: props.surface_area_mm2,
        surface_area_in2: props.surface_area_in2,
        centroid_mm: props.centroid_mm,
        recommended_bar_stock_in,
        material_removal_mm3,
        material_removal_in3,
        mrr_pct,
        estimated_setups,
        setup_approach_axes,
        detected_holes,
        detected_pockets,
        alloy_mass_lb,
        alloy_estimates,
        formatted_size: display_units.format_dims_mm(size_mm),
        formatted_obb: display_units.format_dims_mm(obb.size_mm),
        formatted_volume: display_units.format_volume_mm3(props.volume_mm3),
        recommended_machine,
        lathe_turning,
        dfm_warnings,
    }
}

/// Runs CNC analysis across every solid in `scene`.
pub fn analyze_scene(
    scene: &Scene,
    display_units: DisplayUnits,
    allowances: &StockAllowances,
) -> SceneCncAnalysis {
    let solids: Vec<SolidCncAnalysis> = scene
        .solids
        .iter()
        .map(|s| analyze_solid(s, display_units, allowances))
        .collect();
    let total_volume_mm3: f64 = solids.iter().map(|s| s.volume_mm3).sum();
    let total_surface_area_mm2: f64 = solids.iter().map(|s| s.surface_area_mm2).sum();
    let total_material_removal_mm3: f64 = solids.iter().map(|s| s.material_removal_mm3).sum();
    let total_holes: usize = solids.iter().map(|s| s.detected_holes.len()).sum();
    let total_pockets: usize = solids.iter().map(|s| s.detected_pockets.len()).sum();

    SceneCncAnalysis {
        digest: scene.digest.clone(),
        display_units,
        solid_count: solids.len(),
        total_volume_mm3,
        total_volume_in3: total_volume_mm3 / MM3_PER_IN3,
        total_surface_area_mm2,
        total_surface_area_in2: total_surface_area_mm2 / MM2_PER_IN2,
        total_material_removal_mm3,
        total_holes,
        total_pockets,
        solids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_manifold::Manifold;

    fn solid_from_manifold(name: &str, m: &Manifold) -> Solid {
        let (verts, stride, indices) = m.to_mesh_f32();
        let positions: Vec<[f32; 3]> = verts
            .chunks_exact(stride)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let normals = vec![[0.0, 0.0, 1.0]; positions.len()];
        Solid {
            name: name.into(),
            positions,
            normals,
            indices,
            ..Solid::default()
        }
    }

    #[test]
    fn rotated_block_obb_recovers_true_dimensions_and_alloy_masses() {
        // 101.6 mm (4") × 50.8 mm (2") × 25.4 mm (1") block rotated 37° around Z
        let raw = Manifold::cube(101.6, 50.8, 25.4, true).rotate(0.0, 0.0, 37.0);
        let solid = solid_from_manifold("rotated_block", &raw);
        let report = analyze_solid(&solid, DisplayUnits::Dual, &StockAllowances::default());

        assert!(report.is_closed);
        // True volume = 4 * 2 * 1 = 8.0 in³ = 131,096.512 mm³
        assert!((report.volume_in3 - 8.0).abs() < 1e-3, "vol_in3 = {}", report.volume_in3);
        let expected_area_mm2 = 2.0 * (101.6 * 50.8 + 50.8 * 25.4 + 25.4 * 101.6);
        assert!(
            (report.surface_area_mm2 - expected_area_mm2).abs() < 1e-1,
            "area = {}",
            report.surface_area_mm2
        );

        // AABB is inflated by rotation, while OBB must recover exact 4" × 2" × 1"
        assert!(report.size_in[0] > 4.2, "AABB should be inflated by 37° rotation");
        assert!((report.obb_in[0] - 4.0).abs() < 1e-3, "obb_in = {:?}", report.obb_in);
        assert!((report.obb_in[1] - 2.0).abs() < 1e-3, "obb_in = {:?}", report.obb_in);
        assert!((report.obb_in[2] - 1.0).abs() < 1e-3, "obb_in = {:?}", report.obb_in);

        // Alloy mass checks for 8.0 in³ block
        let mass_6061 = report.alloy_mass_lb["6061-T6"];
        let mass_304 = report.alloy_mass_lb["304 SS"];
        let mass_1018 = report.alloy_mass_lb["1018 Steel"];
        let mass_delrin = report.alloy_mass_lb["Delrin"];
        assert!((mass_6061 - 0.7803).abs() < 0.01, "6061-T6 mass_lb = {mass_6061}");
        assert!((mass_304 - 2.312).abs() < 0.02, "304 SS mass_lb = {mass_304}");
        assert!((mass_1018 - 2.275).abs() < 0.02, "1018 Steel mass_lb = {mass_1018}");
        assert!((mass_delrin - 0.4075).abs() < 0.01, "Delrin mass_lb = {mass_delrin}");

        // Bar stock sizing & MRR
        let stock = &report.recommended_bar_stock_in;
        assert!(stock.billet_volume_in3 > report.volume_in3);
        assert!(report.mrr_pct > 0.0 && report.mrr_pct < 90.0);
        assert!(stock.parts_per_12ft_bar >= 30);
        assert!(report.formatted_obb.contains('"') && report.formatted_obb.contains("mm"));
    }

    fn cylinder_manifold(height: f32, radius: f32, sides: u32) -> Manifold {
        let mut verts: Vec<f32> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        // Bottom ring (0..sides) and top ring (sides..2*sides), plus bottom center (2*sides) and top center (2*sides+1)
        for k in 0..sides {
            let a = (k as f32 / sides as f32) * std::f32::consts::TAU;
            verts.extend([radius * a.cos(), radius * a.sin(), 0.0]);
        }
        for k in 0..sides {
            let a = (k as f32 / sides as f32) * std::f32::consts::TAU;
            verts.extend([radius * a.cos(), radius * a.sin(), height]);
        }
        let bot_center = 2 * sides;
        let top_center = 2 * sides + 1;
        verts.extend([0.0, 0.0, 0.0]);
        verts.extend([0.0, 0.0, height]);
        for k in 0..sides {
            let next = (k + 1) % sides;
            let b0 = k;
            let b1 = next;
            let t0 = sides + k;
            let t1 = sides + next;
            // Side quad (outward winding)
            indices.extend([b0, b1, t1, b0, t1, t0]);
            // Bottom cap (-Z)
            indices.extend([bot_center, b1, b0]);
            // Top cap (+Z)
            indices.extend([top_center, t0, t1]);
        }
        Manifold::from_mesh_f32(&verts, 3, &indices).unwrap()
    }

    #[test]
    fn detects_through_holes_cross_drilled_setups_and_pockets() {
        // 80 × 50 × 20 mm block with:
        // - Two Ø8 mm through-holes along Z
        // - One Ø6 mm cross-drilled through-hole along X (adds a 2nd setup!)
        // - One 24 × 18 × 6 mm top pocket
        let block = Manifold::cube(80.0, 50.0, 20.0, false);
        let hole_z1 = cylinder_manifold(30.0, 4.0, 32).translate(15.0, 25.0, -5.0);
        let hole_z2 = cylinder_manifold(30.0, 4.0, 32).translate(65.0, 25.0, -5.0);
        let hole_x = cylinder_manifold(90.0, 3.0, 32)
            .rotate(0.0, 90.0, 0.0)
            .translate(-5.0, 10.0, 10.0);
        let pocket = Manifold::cube(24.0, 18.0, 10.0, false).translate(28.0, 16.0, 14.0);

        let machined = block
            .difference(&hole_z1)
            .difference(&hole_z2)
            .difference(&hole_x)
            .difference(&pocket);

        let solid = solid_from_manifold("machined_manifold", &machined);
        let report = analyze_solid(&solid, DisplayUnits::In, &StockAllowances::default());

        assert!(report.is_closed);
        assert!(
            report.detected_holes.len() >= 3,
            "expected >= 3 cylindrical holes, got {:?}",
            report.detected_holes
        );
        assert!(
            report
                .detected_holes
                .iter()
                .any(|h| (h.diameter_mm - 8.0).abs() < 0.2 && h.kind == HoleKind::Through),
            "expected Ø8mm through hole: {:?}",
            report.detected_holes
        );
        assert!(
            report
                .detected_holes
                .iter()
                .any(|h| (h.diameter_mm - 6.0).abs() < 0.2),
            "expected Ø6mm cross hole: {:?}",
            report.detected_holes
        );
        assert!(
            !report.detected_pockets.is_empty(),
            "expected top pocket to be detected"
        );
        assert!(
            report.estimated_setups >= 2,
            "cross-drilled hole requires >= 2 setups, got {}",
            report.estimated_setups
        );
    }

    #[test]
    fn display_units_format_mm_in_and_dual() {
        assert_eq!(DisplayUnits::parse("dual"), Some(DisplayUnits::Dual));
        assert_eq!(DisplayUnits::parse("in"), Some(DisplayUnits::In));
        assert_eq!(DisplayUnits::parse("mm"), Some(DisplayUnits::Mm));
        assert!(DisplayUnits::In.format_length_mm(25.4).contains("1.0000\""));
        assert!(DisplayUnits::Mm.format_length_mm(25.4).contains("25.400 mm"));
        let dual = DisplayUnits::Dual.format_length_mm(25.4);
        assert!(dual.contains("1.0000\"") && dual.contains("25.400 mm"));
    }

    #[test]
    fn alloy_presets_include_17_4ph_7075_316l_4140_with_machinability_factors() {
        assert_eq!(AlloyKind::parse("17-4PH"), Some(AlloyKind::Stainless174Ph));
        assert_eq!(AlloyKind::parse("7075-T6"), Some(AlloyKind::Aluminum7075T6));
        assert_eq!(AlloyKind::parse("316L"), Some(AlloyKind::Stainless316L));
        assert_eq!(AlloyKind::parse("4140"), Some(AlloyKind::Steel4140));
        assert_eq!(AlloyKind::parse("Inconel 718"), Some(AlloyKind::Inconel718));

        let p174 = AlloyKind::Stainless174Ph.preset();
        let p7075 = AlloyKind::Aluminum7075T6.preset();
        let p316l = AlloyKind::Stainless316L.preset();
        let p4140 = AlloyKind::Steel4140.preset();
        assert!((p174.density_g_cm3 - 7.75).abs() < 1e-6);
        assert!((p7075.density_g_cm3 - 2.81).abs() < 1e-6);
        assert!((p316l.density_g_cm3 - 8.00).abs() < 1e-6);
        assert!((p4140.density_g_cm3 - 7.85).abs() < 1e-6);
        assert!(p7075.mrr_multiplier > p4140.mrr_multiplier);
        assert!(p4140.mrr_multiplier > p316l.mrr_multiplier);
        assert!(p316l.tool_wear_factor > p7075.tool_wear_factor);
    }

    #[test]
    fn rotational_symmetry_classifies_turned_shaft_as_haas_st15_vs_prismatic_vf2ss() {
        // Stepped cylindrical shaft along Z: Ø50mm × 30mm flange + Ø30mm × 70mm shaft.
        let flange = cylinder_manifold(30.0, 25.0, 48);
        let journal = cylinder_manifold(70.0, 15.0, 48).translate(0.0, 0.0, 30.0);
        let shaft = flange.union(&journal);
        let shaft_solid = solid_from_manifold("stepped_shaft", &shaft);
        let shaft_report = analyze_solid(&shaft_solid, DisplayUnits::In, &StockAllowances::default());

        assert!(shaft_report.lathe_turning.is_rotational);
        assert_eq!(
            shaft_report.recommended_machine,
            RecommendedMachineKind::LatheTurning
        );
        assert_eq!(shaft_report.lathe_turning.recommended_machine_label, "Haas ST-15");
        assert!(!shaft_report.lathe_turning.requires_live_tooling);
        assert!((shaft_report.lathe_turning.finished_od_mm - 50.0).abs() < 0.5);
        assert!((shaft_report.lathe_turning.finished_length_mm - 100.0).abs() < 0.5);
        assert!(shaft_report.lathe_turning.recommended_bar_od_in >= 2.0);
        assert!(shaft_report.lathe_turning.estimated_turning_cycle_minutes > 1.0);
        assert!(
            shaft_report
                .lathe_turning
                .cycle_minutes_for_alloy(AlloyKind::Stainless174Ph)
                > shaft_report
                    .lathe_turning
                    .cycle_minutes_for_alloy(AlloyKind::Aluminum7075T6)
        );
        assert!(
            shaft_report
                .alloy_estimates
                .iter()
                .any(|e| e.alloy == AlloyKind::Stainless174Ph)
        );

        // Prismatic rectangular block -> Haas VF-2SS mill, NOT lathe!
        let block = Manifold::cube(100.0, 60.0, 25.0, true);
        let block_solid = solid_from_manifold("prismatic_bracket", &block);
        let block_report = analyze_solid(&block_solid, DisplayUnits::In, &StockAllowances::default());
        assert!(!block_report.lathe_turning.is_rotational);
        assert_eq!(
            block_report.recommended_machine,
            RecommendedMachineKind::Mill3Axis
        );
        assert_eq!(block_report.lathe_turning.recommended_machine_label, "Haas VF-2SS");
    }
}

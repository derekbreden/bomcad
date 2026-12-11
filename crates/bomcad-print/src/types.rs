use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u32)]
pub enum RoadKind {
    Model = 0,
    Support = 1,
    SupportInterface = 2,
    Bridge = 3,
}

impl RoadKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Support,
            2 => Self::SupportInterface,
            3 => Self::Bridge,
            _ => Self::Model,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PrintRoad {
    pub ax: f32,
    pub ay: f32,
    pub az: f32,
    pub bx: f32,
    pub by: f32,
    pub bz: f32,
    pub width: f32,
    pub height: f32,
    pub kind: RoadKind,
    pub layer: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TrackSample {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub speed: f32,
    pub layer: u32,
    pub feature_id: u32,
    pub deposited: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrintPlayback {
    pub id: String,
    pub title: String,
    pub source_name: String,
    pub gcode_sha256: String,
    pub bed_width: f32,
    pub bed_depth: f32,
    pub origin: [f32; 3],
    pub default_speed: f32,
    pub total_seconds: f32,
    pub sample_interval: f32,
    pub first_layer: u32,
    pub last_layer: u32,
    pub features: Vec<String>,
    pub roads: Vec<PrintRoad>,
    pub track: Vec<TrackSample>,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub filament_grams: Option<f32>,
    pub process: BTreeMap<String, String>,
    pub resolved_project_path: Option<String>,
    pub resolved_slice_path: Option<String>,
    pub resolved_stl_paths: Vec<String>,
    pub archive_download_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatePartRef {
    pub label: String,
    pub material: String,
    pub quantity: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelatedPrintRef {
    pub label: String,
    pub material: Option<String>,
    pub href: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlateSummary {
    pub id: String,
    pub label: String,
    pub scope: String,
    pub material: String,
    pub filament: String,
    pub detail: String,
    pub plate_index: u32,
    pub layers: u32,
    pub estimated_seconds: f32,
    pub filament_grams: Option<f32>,
    pub thumbnail_path: Option<String>,
    pub replay_path: Option<String>,
    pub resolved_open_path: Option<String>,
    pub resolved_open_kind: Option<String>, /* "project_3mf" | "slice_gcode_3mf" | "stl" | "archive" */
    pub parts: Vec<PlatePartRef>,
    pub related_prints: Vec<RelatedPrintRef>,
    pub process: BTreeMap<String, String>,
}

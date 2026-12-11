use crate::types::{AgentUiEvent, build_open_links, now_iso8601_utc};
use base64::Engine as _;
use bomcad_project::ProjectSession;
use bomcad_render::RenderOptions;
use serde_json::{Value, json};

/// Canonical list of all 15 BOMCAD MCP tool names.
pub const ALL_TOOL_NAMES: &[&str] = &[
    "bomcad_project_overview",
    "bomcad_search",
    "bomcad_list_parts",
    "bomcad_material_info",
    "bomcad_where",
    "bomcad_gap",
    "bomcad_overlap",
    "bomcad_ray",
    "bomcad_section",
    "bomcad_render_view",
    "bomcad_fit_check",
    "bomcad_cost_plan",
    "bomcad_build_plan",
    "bomcad_run_checks",
    "bomcad_open_tab",
];

/// Result of dispatching a single MCP tool call.
pub struct ToolExecution {
    /// Complete MCP `tools/call` `result` object (`content`, optional `structuredContent`, optional `isError`).
    pub result: Value,
    /// Concise summary stored in the activity feed.
    pub summary: String,
    /// Optional target place (e.g. `"parts"`, `"cost"`, `"build"`, `"agent"`).
    pub target_place: Option<String>,
    /// Optional target identifier (material ID, solid name, plate ID, etc.).
    pub target_id: Option<String>,
    /// Whether the tool succeeded (`!isError`).
    pub ok: bool,
    /// Optional explicit UI event (used by `bomcad_open_tab`).
    pub ui_event: Option<AgentUiEvent>,
}

/// Returns the JSON array of all 15 MCP tool descriptors with schemas and annotations.
pub fn tool_definitions() -> Vec<Value> {
    let ro_annotations = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    let ui_annotations = json!({
        "readOnlyHint": false,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });

    vec![
        json!({
            "name": "bomcad_project_overview",
            "title": "Project Overview",
            "description": "Returns high-level hardware project metadata: project name, root path, default 3D model key, available 3D models, and live counts of parts, materials, print plates, engineering changes, guides, drawings, fits, and verification checks.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_search",
            "title": "Search Project",
            "description": "Unified fuzzy search across parts, BOM materials, named placement locations, sliced print plates, assembly guides, engineering drawings, clearance fits, and change history.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query (part number like BVM-0002, description, alias, supplier, plate, guide, or fit)."
                    },
                    "category": {
                        "type": "string",
                        "description": "Optional category filter (e.g. 'all', 'material', 'location', 'plate', 'guide', 'drawing', 'fit', 'change')."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 25,
                        "description": "Maximum number of hits to return."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_list_parts",
            "title": "List Parts & 3D Solids",
            "description": "Lists project materials and/or 3D solids in a model, filterable by material kind, acquisition group, or search substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "description": "Optional material kind filter (e.g. 'assembly', 'manufactured', 'purchased', 'tooling')."
                    },
                    "acquisition": {
                        "type": "string",
                        "description": "Optional acquisition group filter ('print_plate', 'made_to_order', 'off_the_shelf', 'assembly', 'tooling', 'other')."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive filter matching ID, description, solid name, or alias."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key; when provided (or when include_solids is true), includes the 3D solids list with bounds and material bindings."
                    },
                    "include_solids": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, also loads the 3D scene and includes all solid meshes."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_material_info",
            "title": "Material Info",
            "description": "Returns complete engineering details for a material ID: BOM children, where-used paths, live stock & buildability, cost rollup, linked 3D models, drawings/guides, clearance fits, and referencing print plates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "material_id": {
                        "type": "string",
                        "description": "Material ID (e.g. 'BVM-0002' or 'HSM-0048')."
                    }
                },
                "required": ["material_id"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_where",
            "title": "Locate 3D Solid",
            "description": "Returns world-space bounding box (min/max mm), center, dimensions, triangle/vertex/B-rep face counts, enclosed volume (mm^3), and surface area (mm^2) of a 3D solid.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "solid": {
                        "type": "string",
                        "description": "Solid name, body name, or material ID (e.g. 'manifold-block' or 'BVM-0002')."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key (defaults to the project's primary assembly)."
                    }
                },
                "required": ["solid"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_gap",
            "title": "Measure Minimum Gap",
            "description": "Computes exact minimum Euclidean triangle-to-triangle clearance (mm), closest witness points on both solids, and separation direction vector.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "solid_a": {
                        "type": "string",
                        "description": "First solid name, body name, or material ID."
                    },
                    "solid_b": {
                        "type": "string",
                        "description": "Second solid name, body name, or material ID."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key (defaults to project default model)."
                    }
                },
                "required": ["solid_a", "solid_b"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_overlap",
            "title": "Check Solid Overlap",
            "description": "Performs exact triangle-triangle interference detection between two 3D solids, returning overlap boolean, intersecting triangle pair count, minimum distance, and estimated penetration depth (mm).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "solid_a": {
                        "type": "string",
                        "description": "First solid name, body name, or material ID."
                    },
                    "solid_b": {
                        "type": "string",
                        "description": "Second solid name, body name, or material ID."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key (defaults to project default model)."
                    }
                },
                "required": ["solid_a", "solid_b"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_ray",
            "title": "3D Pick Raycast",
            "description": "Casts a ray from (ox, oy, oz) along (dx, dy, dz) in world millimeters, returning hit solid, material ID, hit point, surface normal, B-rep face index, source file:line provenance, authored feature, and Pick v1 text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ox": { "type": "number", "description": "Ray origin X (mm)." },
                    "oy": { "type": "number", "description": "Ray origin Y (mm)." },
                    "oz": { "type": "number", "description": "Ray origin Z (mm)." },
                    "dx": { "type": "number", "description": "Ray direction X." },
                    "dy": { "type": "number", "description": "Ray direction Y." },
                    "dz": { "type": "number", "description": "Ray direction Z." },
                    "origin": {
                        "type": "array",
                        "items": { "type": "number" },
                        "minItems": 3,
                        "maxItems": 3,
                        "description": "Alternative [ox, oy, oz] origin array (mm)."
                    },
                    "dir": {
                        "type": "array",
                        "items": { "type": "number" },
                        "minItems": 3,
                        "maxItems": 3,
                        "description": "Alternative [dx, dy, dz] direction array."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key."
                    },
                    "hidden": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional solid names to ignore during raycast."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_section",
            "title": "Cross-Section Plane Cut",
            "description": "Slices the 3D scene with a plane along an axis ('x', 'y', or 'z') or custom normal vector at offset_mm from scene center, returning cut solids, contour segment counts, and 2D section bounds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "axis": {
                        "type": "string",
                        "enum": ["x", "y", "z", "X", "Y", "Z"],
                        "description": "Cardinal plane normal axis ('x', 'y', or 'z')."
                    },
                    "normal": {
                        "type": "array",
                        "items": { "type": "number" },
                        "minItems": 3,
                        "maxItems": 3,
                        "description": "Custom plane normal [nx, ny, nz] (overrides axis)."
                    },
                    "offset_mm": {
                        "type": "number",
                        "default": 0.0,
                        "description": "Signed offset along normal from scene center in millimeters."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional 3D model key."
                    },
                    "include_segments": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, includes up to 256 sample 2D/3D contour segments."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_render_view",
            "title": "Render 3D Studio PNG",
            "description": "Renders a studio PBR, blueprint X-ray, cross-section, or fit-inspection PNG image of the 3D assembly or part from any camera angle. Returns an inline PNG image.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": { "type": "string", "description": "Optional 3D model key." },
                    "width": { "type": "integer", "minimum": 64, "maximum": 2048, "default": 960 },
                    "height": { "type": "integer", "minimum": 64, "maximum": 2048, "default": 720 },
                    "preset": {
                        "type": "string",
                        "enum": ["iso", "iso-left", "iso-back", "front", "back", "left", "right", "top", "bottom"],
                        "description": "Optional camera angle preset."
                    },
                    "azimuth_deg": { "type": "number", "description": "Horizontal orbit angle in degrees (default -45)." },
                    "elevation_deg": { "type": "number", "description": "Vertical orbit elevation in degrees (default 35.264)." },
                    "orthographic": { "type": "boolean", "default": false },
                    "xray": { "type": "boolean", "default": false, "description": "Blueprint X-ray translucent mode with crisp feature edges." },
                    "show_edges": { "type": "boolean", "default": true },
                    "only_solids": { "type": "array", "items": { "type": "string" } },
                    "hide_solids": { "type": "array", "items": { "type": "string" } },
                    "highlight_solids": { "type": "array", "items": { "type": "string" }, "description": "Solids highlighted in warm orange #ff7a3c." },
                    "section_axis": { "type": "string", "enum": ["x", "y", "z", "X", "Y", "Z"] },
                    "section_normal": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "section_offset_mm": { "type": "number", "default": 0.0 },
                    "fit_pair": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 2,
                        "maxItems": 2,
                        "description": "Pair [solid_a, solid_b] highlighted in magenta & teal with remaining parts ghosted."
                    },
                    "fit_apart_offset": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "caliper_line": {
                        "type": "array",
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                        "minItems": 2,
                        "maxItems": 2,
                        "description": "3D caliper line [[x0,y0,z0],[x1,y1,z1]] drawn in bright orange."
                    },
                    "transparent_bg": { "type": "boolean", "default": false },
                    "zoom": { "type": "number", "default": 1.0 }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_fit_check",
            "title": "Check Mechanical Fit",
            "description": "Computes a live 3D clearance/interference fit check between two solids for a motion class ('static', 'sliding', or 'press') and returns matching authored project fits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "solid_a": { "type": "string", "description": "Host solid name or material ID." },
                    "solid_b": { "type": "string", "description": "Mating solid name or material ID." },
                    "motion": {
                        "type": "string",
                        "enum": ["static", "sliding", "press", "slip"],
                        "default": "static",
                        "description": "Mechanical motion class ('static'=0.15 mm, 'sliding'=0.25 mm, 'press'=-0.05 mm)."
                    },
                    "model": { "type": "string", "description": "Optional 3D model key." }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_cost_plan",
            "title": "Cost & Production Forecast",
            "description": "Returns full unit BOM cost, labor minutes/cost, machine print hours, investment recovery break-even, Unit 1..N production forecast, and purchasing shortages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "finish": {
                        "type": "string",
                        "default": "white",
                        "description": "Product finish variant (e.g. 'white' or 'black')."
                    },
                    "horizon": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "default": 10,
                        "description": "Number of future units (1..20) to forecast."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_build_plan",
            "title": "Build Plan & Capacity",
            "description": "Computes 'What can we build?' for a material ID, quantity, and finish: max buildable capacity, materials to make vs pull from stock, resource shortages, and attended/print work required.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "material_id": {
                        "type": "string",
                        "description": "Target assembly or material ID (defaults to project root)."
                    },
                    "quantity": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 1,
                        "description": "Desired build quantity."
                    },
                    "finish": {
                        "type": "string",
                        "default": "white",
                        "description": "Finish variant (e.g. 'white' or 'black')."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_run_checks",
            "title": "Run Project Checks",
            "description": "Runs the full engineering verification suite across BOM-vs-3D bindings, clearance fits, stock shortages, unpriced BOM lines, print plates, and guides/drawings.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "finish": {
                        "type": "string",
                        "default": "white",
                        "description": "Finish variant for stock/cost verification."
                    }
                },
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }),
        json!({
            "name": "bomcad_open_tab",
            "title": "Open Tab in BOMCAD App",
            "description": "Opens or focuses a specific tab or place directly inside the running BOMCAD macOS app with an orange arrival sweep, and returns both clickable deep links (bomcad://open?... and https://bomcad.com/open?...).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place": { "type": "string", "description": "Top-level place ('parts', 'changes', 'guides', 'cost', 'build', 'agent')." },
                    "part": { "type": "string", "description": "Material ID to open (e.g. 'BVM-0002')." },
                    "model": { "type": "string", "description": "3D model key to open." },
                    "view": { "type": "string", "enum": ["3d", "print", "fit", "drawing"], "description": "Sub-mode within a part tab." },
                    "plate": { "type": "string", "description": "Print plate ID to open." },
                    "fit": { "type": "string", "description": "Authored fit ID to inspect." },
                    "host": { "type": "string", "description": "Host solid name for live fit inspection." },
                    "mate": { "type": "string", "description": "Mate solid name for live fit inspection." },
                    "change": { "type": "string", "description": "Engineering change ID to inspect." },
                    "guide": { "type": "string", "description": "Guide or drawing ID/path to open." },
                    "pick": { "type": "string", "description": "Solid name or search query to highlight/pick." },
                    "layer": { "type": "integer", "minimum": 0, "description": "Optional print layer index to scrub to." }
                },
                "additionalProperties": false
            },
            "annotations": ui_annotations
        }),
    ]
}

/// Dispatches a tool call by name against a locked `ProjectSession`.
pub fn execute_tool(session: &ProjectSession, name: &str, args: &Value) -> ToolExecution {
    match name {
        "bomcad_project_overview" => tool_project_overview(session),
        "bomcad_search" => tool_search(session, args),
        "bomcad_list_parts" => tool_list_parts(session, args),
        "bomcad_material_info" => tool_material_info(session, args),
        "bomcad_where" => tool_where(session, args),
        "bomcad_gap" => tool_gap(session, args),
        "bomcad_overlap" => tool_overlap(session, args),
        "bomcad_ray" => tool_ray(session, args),
        "bomcad_section" => tool_section(session, args),
        "bomcad_render_view" => tool_render_view(session, args),
        "bomcad_fit_check" => tool_fit_check(session, args),
        "bomcad_cost_plan" => tool_cost_plan(session, args),
        "bomcad_build_plan" => tool_build_plan(session, args),
        "bomcad_run_checks" => tool_run_checks(session, args),
        "bomcad_open_tab" => tool_open_tab(args),
        other => error_execution(
            format!("Unknown tool '{other}'"),
            None,
            None,
        ),
    }
}

fn ok_json_execution(
    text: String,
    structured: Value,
    summary: String,
    target_place: Option<String>,
    target_id: Option<String>,
) -> ToolExecution {
    ToolExecution {
        result: json!({
            "content": [
                { "type": "text", "text": text }
            ],
            "structuredContent": structured
        }),
        summary,
        target_place,
        target_id,
        ok: true,
        ui_event: None,
    }
}

fn error_execution(
    message: String,
    target_place: Option<String>,
    target_id: Option<String>,
) -> ToolExecution {
    ToolExecution {
        result: json!({
            "isError": true,
            "content": [
                { "type": "text", "text": format!("Error: {message}") }
            ]
        }),
        summary: message,
        target_place,
        target_id,
        ok: false,
        ui_event: None,
    }
}

fn arg_str<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for &k in keys {
        if let Some(s) = args.get(k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn arg_f64(args: &Value, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(n) = args.get(k).and_then(Value::as_f64)
            && n.is_finite()
        {
            return Some(n);
        }
    }
    None
}

fn arg_u64(args: &Value, keys: &[&str]) -> Option<u64> {
    for &k in keys {
        if let Some(n) = args.get(k).and_then(Value::as_u64) {
            return Some(n);
        }
    }
    None
}

fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn arg_str_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn arg_vec3_f64(args: &Value, key: &str) -> Option<[f64; 3]> {
    let arr = args.get(key)?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    let z = arr[2].as_f64()?;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some([x, y, z])
    } else {
        None
    }
}

fn arg_vec3_f32(args: &Value, key: &str) -> Option<[f32; 3]> {
    let [x, y, z] = arg_vec3_f64(args, key)?;
    Some([x as f32, y as f32, z as f32])
}

fn axis_to_normal(axis: &str) -> Option<[f64; 3]> {
    match axis.trim().to_ascii_lowercase().as_str() {
        "x" | "+x" => Some([1.0, 0.0, 0.0]),
        "-x" => Some([-1.0, 0.0, 0.0]),
        "y" | "+y" => Some([0.0, 1.0, 0.0]),
        "-y" => Some([0.0, -1.0, 0.0]),
        "z" | "+z" => Some([0.0, 0.0, 1.0]),
        "-z" => Some([0.0, 0.0, -1.0]),
        _ => None,
    }
}

// ----------------------------------------------------------------------------
// 1. bomcad_project_overview
// ----------------------------------------------------------------------------
fn tool_project_overview(session: &ProjectSession) -> ToolExecution {
    let ov = session.overview();
    let structured = serde_json::to_value(&ov).unwrap_or_else(|_| json!({}));
    let text = format!(
        "Project: {} ({})\nRoot: {}\nDefault model: {}\nMaterials: {} ({} parts) · Plates: {} · Changes: {} · Guides: {} · Drawings: {} · Fits: {}\nChecks: {} pass, {} warn, {} fail",
        ov.name,
        if ov.is_sample { "sample" } else { "local folder" },
        ov.root_path,
        ov.default_model_key.as_deref().unwrap_or("none"),
        ov.stats.materials_count,
        ov.stats.parts_count,
        ov.stats.plates_count,
        ov.stats.changes_count,
        ov.stats.guides_count,
        ov.stats.drawings_count,
        ov.stats.fits_count,
        ov.stats.checks_passed,
        ov.stats.checks_warn,
        ov.stats.checks_fail,
    );
    let summary = format!(
        "{} ({} materials, {} plates)",
        ov.name, ov.stats.materials_count, ov.stats.plates_count
    );
    ok_json_execution(text, structured, summary, None, None)
}

// ----------------------------------------------------------------------------
// 2. bomcad_search
// ----------------------------------------------------------------------------
fn tool_search(session: &ProjectSession, args: &Value) -> ToolExecution {
    let Some(query) = arg_str(args, &["query", "q"]) else {
        return error_execution("Missing required parameter 'query'".into(), None, None);
    };
    let category = arg_str(args, &["category"]);
    let limit = arg_u64(args, &["limit"]).unwrap_or(25).clamp(1, 200) as usize;

    let mut resp = session.search(query, if category.is_some() { 200 } else { limit });
    if let Some(cat) = category {
        let cat_lower = cat.to_ascii_lowercase();
        if cat_lower != "all" {
            resp.hits.retain(|h| {
                h.item_type.to_ascii_lowercase().contains(&cat_lower)
                    || h.category.to_ascii_lowercase().contains(&cat_lower)
                    || h.badge.to_ascii_lowercase().contains(&cat_lower)
            });
            resp.total = resp.hits.len();
            resp.hits.truncate(limit);
        }
    }

    let structured = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
    let mut lines = vec![format!(
        "Search '{}' -> {} hit(s):",
        resp.query,
        resp.hits.len()
    )];
    for h in resp.hits.iter().take(15) {
        lines.push(format!(
            "- [{}] {} — {} (score {:.1})",
            h.badge, h.title, h.subtitle, h.score
        ));
    }
    let summary = format!("Search '{}' ({} hits)", resp.query, resp.total);
    ok_json_execution(
        lines.join("\n"),
        structured,
        summary,
        Some("parts".into()),
        resp.hits.first().and_then(|h| h.material_id.clone()),
    )
}

// ----------------------------------------------------------------------------
// 3. bomcad_list_parts
// ----------------------------------------------------------------------------
fn tool_list_parts(session: &ProjectSession, args: &Value) -> ToolExecution {
    let kind_filter = arg_str(args, &["kind"]).map(str::to_ascii_lowercase);
    let acq_filter = arg_str(args, &["acquisition", "acquisition_group"]).map(str::to_ascii_lowercase);
    let query_filter = arg_str(args, &["query", "q"]).map(str::to_ascii_lowercase);
    let model_arg = arg_str(args, &["model", "model_key"]);
    let include_solids = arg_bool(args, "include_solids", model_arg.is_some());

    let parts = session.parts();
    let filtered_materials: Vec<Value> = parts
        .materials
        .iter()
        .filter(|m| {
            if let Some(ref k) = kind_filter
                && m.kind.to_ascii_lowercase() != *k
            {
                return false;
            }
            if let Some(ref a) = acq_filter
                && m.acquisition_group.to_ascii_lowercase() != *a
            {
                return false;
            }
            if let Some(ref q) = query_filter {
                let matches = m.id.to_ascii_lowercase().contains(q)
                    || m.description.to_ascii_lowercase().contains(q)
                    || m.short_name
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(q))
                    || m.aliases
                        .iter()
                        .any(|a| a.to_ascii_lowercase().contains(q))
                    || m.manufacturer_number
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(q));
                if !matches {
                    return false;
                }
            }
            true
        })
        .map(|m| {
            json!({
                "id": m.id,
                "description": m.description,
                "short_name": m.short_name,
                "kind": m.kind,
                "acquisition_group": m.acquisition_group,
                "provider": m.provider,
                "manufacturer_number": m.manufacturer_number,
                "primary_model_key": m.primary_model_key,
                "cost_usd": m.cost.as_ref().map(|c| c.rollup_total_usd),
                "stock_status": m.stock.as_ref().map(|s| s.status.as_str()),
                "on_hand": m.stock.as_ref().and_then(|s| s.on_hand),
                "has_print": m.has_print,
                "has_fit": m.has_fit,
                "has_drawing": m.has_drawing
            })
        })
        .collect();

    let mut solids_json: Option<Vec<Value>> = None;
    let mut loaded_model_key: Option<String> = None;
    if include_solids {
        match session.load_scene(model_arg) {
            Ok(scene) => {
                loaded_model_key = Some(scene.model_key.clone());
                let list: Vec<Value> = scene
                    .solids
                    .iter()
                    .filter(|s| {
                        if let Some(ref q) = query_filter {
                            s.name.to_ascii_lowercase().contains(q)
                                || s.body_name.to_ascii_lowercase().contains(q)
                                || s.material_id
                                    .as_deref()
                                    .is_some_and(|m| m.to_ascii_lowercase().contains(q))
                        } else {
                            true
                        }
                    })
                    .map(|s| {
                        let mat = s
                            .material_id
                            .clone()
                            .or_else(|| session.resolve_solid_material(&scene.model_key, &s.name));
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "body_name": s.body_name,
                            "material_id": mat,
                            "triangles": s.triangle_count(),
                            "vertices": s.positions.len(),
                            "bounds_min": s.bounds.min,
                            "bounds_max": s.bounds.max
                        })
                    })
                    .collect();
                solids_json = Some(list);
            }
            Err(e) => {
                return error_execution(
                    format!("Failed to load 3D model: {e}"),
                    Some("parts".into()),
                    model_arg.map(str::to_string),
                );
            }
        }
    }

    let mat_count = filtered_materials.len();
    let solid_count = solids_json.as_ref().map(|v| v.len()).unwrap_or(0);
    let mut lines = vec![format!("{} material(s) matched.", mat_count)];
    for m in filtered_materials.iter().take(25) {
        lines.push(format!(
            "- {} ({}, {}): {}",
            m["id"].as_str().unwrap_or(""),
            m["kind"].as_str().unwrap_or(""),
            m["acquisition_group"].as_str().unwrap_or(""),
            m["description"].as_str().unwrap_or("")
        ));
    }
    if let Some(ref solids) = solids_json {
        lines.push(format!(
            "\n{} 3D solid(s) in '{}':",
            solids.len(),
            loaded_model_key.as_deref().unwrap_or("")
        ));
        for s in solids.iter().take(25) {
            lines.push(format!(
                "- {} [mat: {}, {} tris]",
                s["name"].as_str().unwrap_or(""),
                s["material_id"].as_str().unwrap_or("unmatched"),
                s["triangles"].as_u64().unwrap_or(0)
            ));
        }
    }

    let structured = json!({
        "default_model_key": parts.default_model_key,
        "materials_count": mat_count,
        "materials": filtered_materials,
        "model_key": loaded_model_key,
        "solids_count": solid_count,
        "solids": solids_json
    });
    let summary = if include_solids {
        format!("Listed {mat_count} materials, {solid_count} solids")
    } else {
        format!("Listed {mat_count} materials")
    };
    ok_json_execution(lines.join("\n"), structured, summary, Some("parts".into()), None)
}

// ----------------------------------------------------------------------------
// 4. bomcad_material_info
// ----------------------------------------------------------------------------
fn tool_material_info(session: &ProjectSession, args: &Value) -> ToolExecution {
    let Some(mat_id) = arg_str(args, &["material_id", "id", "part"]) else {
        return error_execution(
            "Missing required parameter 'material_id'".into(),
            Some("parts".into()),
            None,
        );
    };
    let Some(mat) = session.material(mat_id) else {
        return error_execution(
            format!("Material '{mat_id}' not found in project"),
            Some("parts".into()),
            Some(mat_id.to_string()),
        );
    };

    let related_fits: Vec<_> = session
        .fits()
        .into_iter()
        .filter(|f| {
            f.host_material.eq_ignore_ascii_case(&mat.id)
                || f.mate_material.eq_ignore_ascii_case(&mat.id)
        })
        .collect();

    let related_plates: Vec<_> = session
        .plates()
        .into_iter()
        .filter(|p| {
            p.material.eq_ignore_ascii_case(&mat.id)
                || p.parts.iter().any(|pp| pp.material.eq_ignore_ascii_case(&mat.id))
        })
        .collect();

    let structured = json!({
        "material": &mat,
        "fits": &related_fits,
        "plates": &related_plates
    });

    let cost_line = mat
        .cost
        .as_ref()
        .map(|c| format!("${:.2} rollup ({:.1} min)", c.rollup_total_usd, c.rollup_minutes))
        .unwrap_or_else(|| "unpriced".into());
    let stock_line = mat
        .stock
        .as_ref()
        .map(|s| {
            format!(
                "{} (on hand: {:?} {}, incoming: {:.2})",
                s.status, s.on_hand, s.unit, s.incoming
            )
        })
        .unwrap_or_else(|| "no stock entry".into());
    let text = format!(
        "{} — {}\nKind: {} · Acquisition: {} · Provider: {}\nCost: {}\nStock: {}\nModels: {} · Docs: {} · BOM items: {} · Where-used: {} · Fits: {} · Plates: {}",
        mat.id,
        mat.description,
        mat.kind,
        mat.acquisition_group,
        mat.provider.as_deref().unwrap_or("—"),
        cost_line,
        stock_line,
        mat.models.len(),
        mat.documents.len(),
        mat.bom_items.len(),
        mat.where_used.len(),
        related_fits.len(),
        related_plates.len()
    );
    let summary = format!("{} ({})", mat.id, mat.description);
    ok_json_execution(
        text,
        structured,
        summary,
        Some("parts".into()),
        Some(mat.id),
    )
}

// ----------------------------------------------------------------------------
// 5. bomcad_where
// ----------------------------------------------------------------------------
fn tool_where(session: &ProjectSession, args: &Value) -> ToolExecution {
    let Some(solid) = arg_str(args, &["solid", "name", "query"]) else {
        return error_execution("Missing required parameter 'solid'".into(), Some("parts".into()), None);
    };
    let model = arg_str(args, &["model", "model_key"]);
    match session.where_solid(model, solid) {
        Ok(res) => {
            let structured = serde_json::to_value(&res).unwrap_or_else(|_| json!({}));
            let text = format!(
                "Solid '{}' (material: {})\nBounds min: [{:.3}, {:.3}, {:.3}] mm\nBounds max: [{:.3}, {:.3}, {:.3}] mm\nCenter:     [{:.3}, {:.3}, {:.3}] mm\nSize:       {:.3} x {:.3} x {:.3} mm\nMesh:       {} tris, {} verts, {} B-rep faces\nVolume:     {:.2} mm^3 · Surface area: {:.2} mm^2",
                res.solid,
                res.material_id.as_deref().unwrap_or("unmatched"),
                res.min[0], res.min[1], res.min[2],
                res.max[0], res.max[1], res.max[2],
                res.center[0], res.center[1], res.center[2],
                res.size[0], res.size[1], res.size[2],
                res.triangles, res.vertices, res.faces,
                res.volume_mm3, res.surface_area_mm2
            );
            let summary = format!(
                "{}: {:.1}x{:.1}x{:.1} mm ({} tris)",
                res.solid, res.size[0], res.size[1], res.size[2], res.triangles
            );
            ok_json_execution(
                text,
                structured,
                summary,
                Some("parts".into()),
                res.material_id.or(Some(res.solid)),
            )
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), Some(solid.to_string())),
    }
}

// ----------------------------------------------------------------------------
// 6. bomcad_gap
// ----------------------------------------------------------------------------
fn tool_gap(session: &ProjectSession, args: &Value) -> ToolExecution {
    let Some(solid_a) = arg_str(args, &["solid_a", "a"]) else {
        return error_execution("Missing required parameter 'solid_a'".into(), Some("parts".into()), None);
    };
    let Some(solid_b) = arg_str(args, &["solid_b", "b"]) else {
        return error_execution("Missing required parameter 'solid_b'".into(), Some("parts".into()), None);
    };
    let model = arg_str(args, &["model", "model_key"]);
    match session.measure_gap(model, solid_a, solid_b) {
        Ok(res) => {
            let structured = serde_json::to_value(&res).unwrap_or_else(|_| json!({}));
            let text = format!(
                "Gap {} <-> {}: {:.4} mm (overlapping: {})\nPoint A: [{:.3}, {:.3}, {:.3}] mm\nPoint B: [{:.3}, {:.3}, {:.3}] mm\nDirection: [{:.4}, {:.4}, {:.4}]",
                res.solid_a,
                res.solid_b,
                res.distance_mm,
                res.overlapping,
                res.point_a[0], res.point_a[1], res.point_a[2],
                res.point_b[0], res.point_b[1], res.point_b[2],
                res.direction[0], res.direction[1], res.direction[2]
            );
            let summary = format!(
                "{} <-> {}: {:.3} mm",
                res.solid_a, res.solid_b, res.distance_mm
            );
            ok_json_execution(
                text,
                structured,
                summary,
                Some("parts".into()),
                Some(format!("{}:{}", res.solid_a, res.solid_b)),
            )
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), Some(solid_a.to_string())),
    }
}

// ----------------------------------------------------------------------------
// 7. bomcad_overlap
// ----------------------------------------------------------------------------
fn tool_overlap(session: &ProjectSession, args: &Value) -> ToolExecution {
    let Some(solid_a) = arg_str(args, &["solid_a", "a"]) else {
        return error_execution("Missing required parameter 'solid_a'".into(), Some("parts".into()), None);
    };
    let Some(solid_b) = arg_str(args, &["solid_b", "b"]) else {
        return error_execution("Missing required parameter 'solid_b'".into(), Some("parts".into()), None);
    };
    let model = arg_str(args, &["model", "model_key"]);
    match session.check_overlap(model, solid_a, solid_b) {
        Ok(res) => {
            let structured = serde_json::to_value(&res).unwrap_or_else(|_| json!({}));
            let text = format!(
                "Overlap {} <-> {}: {}\nIntersecting triangle pairs: {}\nMin distance: {:.4} mm\nEstimated penetration: {:.4} mm\nSample point: {:?}",
                res.solid_a,
                res.solid_b,
                if res.overlaps { "INTERFERENCE" } else { "CLEAR" },
                res.intersecting_triangle_pairs,
                res.min_distance_mm,
                res.estimated_penetration_mm,
                res.sample_point
            );
            let summary = format!(
                "{} <-> {}: {}",
                res.solid_a,
                res.solid_b,
                if res.overlaps {
                    format!("overlap ({:.3} mm)", res.estimated_penetration_mm)
                } else {
                    format!("clear ({:.3} mm)", res.min_distance_mm)
                }
            );
            ok_json_execution(
                text,
                structured,
                summary,
                Some("parts".into()),
                Some(format!("{}:{}", res.solid_a, res.solid_b)),
            )
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), Some(solid_a.to_string())),
    }
}

// ----------------------------------------------------------------------------
// 8. bomcad_ray
// ----------------------------------------------------------------------------
fn tool_ray(session: &ProjectSession, args: &Value) -> ToolExecution {
    let origin = if let Some(arr) = arg_vec3_f64(args, "origin") {
        arr
    } else {
        match (
            arg_f64(args, &["ox"]),
            arg_f64(args, &["oy"]),
            arg_f64(args, &["oz"]),
        ) {
            (Some(x), Some(y), Some(z)) => [x, y, z],
            _ => {
                return error_execution(
                    "Missing ray origin: provide (ox, oy, oz) or origin: [x, y, z]".into(),
                    Some("parts".into()),
                    None,
                );
            }
        }
    };

    let dir = if let Some(arr) = arg_vec3_f64(args, "dir") {
        arr
    } else {
        match (
            arg_f64(args, &["dx"]),
            arg_f64(args, &["dy"]),
            arg_f64(args, &["dz"]),
        ) {
            (Some(x), Some(y), Some(z)) => [x, y, z],
            _ => {
                return error_execution(
                    "Missing ray direction: provide (dx, dy, dz) or dir: [x, y, z]".into(),
                    Some("parts".into()),
                    None,
                );
            }
        }
    };

    let model = arg_str(args, &["model", "model_key"]);
    let hidden = arg_str_vec(args, "hidden");
    match session.raycast(model, origin, dir, &hidden) {
        Ok(Some(hit)) => {
            let structured = json!({
                "hit": true,
                "result": &hit
            });
            let text = format!(
                "Ray hit '{}' (material: {}, dist {:.3} mm)\nPoint: [{:.3}, {:.3}, {:.3}] mm · Normal: [{:.3}, {:.3}, {:.3}]\nFace: {:?} · Source: {}\n{}",
                hit.solid,
                hit.material_id.as_deref().unwrap_or("unmatched"),
                hit.distance_mm,
                hit.point[0], hit.point[1], hit.point[2],
                hit.normal[0], hit.normal[1], hit.normal[2],
                hit.face_index,
                hit.face_source.as_deref().unwrap_or("—"),
                hit.pick_text
            );
            let summary = format!("Ray hit {} at {:.1} mm", hit.solid, hit.distance_mm);
            ok_json_execution(
                text,
                structured,
                summary,
                Some("parts".into()),
                hit.material_id.or(Some(hit.solid)),
            )
        }
        Ok(None) => {
            let structured = json!({
                "hit": false,
                "result": Value::Null
            });
            ok_json_execution(
                "Ray missed all visible solids.".into(),
                structured,
                "Ray miss".into(),
                Some("parts".into()),
                None,
            )
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), None),
    }
}

// ----------------------------------------------------------------------------
// 9. bomcad_section
// ----------------------------------------------------------------------------
fn tool_section(session: &ProjectSession, args: &Value) -> ToolExecution {
    let normal = if let Some(n) = arg_vec3_f64(args, "normal") {
        n
    } else if let Some(axis) = arg_str(args, &["axis"]) {
        match axis_to_normal(axis) {
            Some(n) => n,
            None => {
                return error_execution(
                    format!("Invalid axis '{axis}' (expected 'x', 'y', or 'z')"),
                    Some("parts".into()),
                    None,
                );
            }
        }
    } else {
        [0.0, 0.0, 1.0]
    };

    let offset_mm = arg_f64(args, &["offset_mm", "offset"]).unwrap_or(0.0);
    let model = arg_str(args, &["model", "model_key"]);
    let include_segments = arg_bool(args, "include_segments", false);

    match session.section(model, normal, offset_mm) {
        Ok(sec) => {
            let mut per_solid_counts: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for seg in &sec.segments {
                *per_solid_counts.entry(seg.solid.clone()).or_insert(0) += 1;
            }
            let total_segments = sec.segments.len();
            let segments_sample = if include_segments {
                Some(sec.segments.iter().take(256).cloned().collect::<Vec<_>>())
            } else {
                None
            };
            let structured = json!({
                "normal": sec.normal,
                "offset_mm": sec.offset_mm,
                "origin": sec.origin,
                "u_axis": sec.u_axis,
                "v_axis": sec.v_axis,
                "min_2d": sec.min_2d,
                "max_2d": sec.max_2d,
                "solids_cut": &sec.solids_cut,
                "segment_count": total_segments,
                "segments_per_solid": per_solid_counts,
                "segments": segments_sample
            });
            let text = format!(
                "Section plane normal [{:.3}, {:.3}, {:.3}] @ {:+.2} mm\nSolids cut ({}): {}\nContour segments: {} · 2D bounds: [{:.2}, {:.2}]..[{:.2}, {:.2}] mm",
                sec.normal[0], sec.normal[1], sec.normal[2],
                sec.offset_mm,
                sec.solids_cut.len(),
                if sec.solids_cut.is_empty() {
                    "none".to_string()
                } else {
                    sec.solids_cut.join(", ")
                },
                total_segments,
                sec.min_2d[0], sec.min_2d[1],
                sec.max_2d[0], sec.max_2d[1]
            );
            let summary = format!(
                "Section @ {:+.1} mm ({} solids, {} segs)",
                sec.offset_mm,
                sec.solids_cut.len(),
                total_segments
            );
            ok_json_execution(text, structured, summary, Some("parts".into()), None)
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), None),
    }
}

// ----------------------------------------------------------------------------
// 10. bomcad_render_view (CRITICAL: image + text content ONLY, NO structuredContent!)
// ----------------------------------------------------------------------------
fn tool_render_view(session: &ProjectSession, args: &Value) -> ToolExecution {
    let model = arg_str(args, &["model", "model_key"]);
    let mut opts = RenderOptions::default();

    if let Some(preset) = arg_str(args, &["preset"]) {
        match preset.to_ascii_lowercase().as_str() {
            "iso" | "isometric" => {
                opts.azimuth_deg = -45.0;
                opts.elevation_deg = 35.264;
            }
            "iso-left" | "left-iso" => {
                opts.azimuth_deg = 45.0;
                opts.elevation_deg = 35.264;
            }
            "iso-back" | "back-iso" => {
                opts.azimuth_deg = 135.0;
                opts.elevation_deg = 35.264;
            }
            "front" => {
                opts.azimuth_deg = 0.0;
                opts.elevation_deg = 0.0;
            }
            "back" | "rear" => {
                opts.azimuth_deg = 180.0;
                opts.elevation_deg = 0.0;
            }
            "right" => {
                opts.azimuth_deg = -90.0;
                opts.elevation_deg = 0.0;
            }
            "left" => {
                opts.azimuth_deg = 90.0;
                opts.elevation_deg = 0.0;
            }
            "top" => {
                opts.azimuth_deg = 0.0;
                opts.elevation_deg = 90.0;
            }
            "bottom" => {
                opts.azimuth_deg = 0.0;
                opts.elevation_deg = -90.0;
            }
            _ => {}
        }
    }

    if let Some(w) = arg_u64(args, &["width"]) {
        opts.width = (w as u32).clamp(64, 2048);
    }
    if let Some(h) = arg_u64(args, &["height"]) {
        opts.height = (h as u32).clamp(64, 2048);
    }
    if let Some(az) = arg_f64(args, &["azimuth_deg", "azimuth"]) {
        opts.azimuth_deg = az as f32;
    }
    if let Some(el) = arg_f64(args, &["elevation_deg", "elevation"]) {
        opts.elevation_deg = el as f32;
    }
    opts.orthographic = arg_bool(args, "orthographic", opts.orthographic);
    opts.xray = arg_bool(args, "xray", opts.xray);
    opts.show_edges = arg_bool(args, "show_edges", opts.show_edges);
    opts.only_solids = arg_str_vec(args, "only_solids");
    opts.hide_solids = arg_str_vec(args, "hide_solids");
    opts.highlight_solids = arg_str_vec(args, "highlight_solids");
    opts.transparent_bg = arg_bool(args, "transparent_bg", opts.transparent_bg);
    if let Some(z) = arg_f64(args, &["zoom"]) {
        opts.zoom = (z as f32).clamp(0.1, 20.0);
    }

    if let Some(n) = arg_vec3_f32(args, "section_normal") {
        opts.section_normal = Some(n);
    } else if let Some(axis) = arg_str(args, &["section_axis"])
        && let Some(n) = axis_to_normal(axis)
    {
        opts.section_normal = Some([n[0] as f32, n[1] as f32, n[2] as f32]);
    }
    if let Some(off) = arg_f64(args, &["section_offset_mm", "section_offset"]) {
        opts.section_offset_mm = off as f32;
    }

    if let Some(pair) = args.get("fit_pair").and_then(Value::as_array)
        && pair.len() == 2
        && let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str())
    {
        opts.fit_pair = Some((a.to_string(), b.to_string()));
    }
    opts.fit_apart_offset = arg_vec3_f32(args, "fit_apart_offset");

    if let Some(cal) = args.get("caliper_line").and_then(Value::as_array)
        && cal.len() == 2
    {
        let p0 = cal[0].as_array().and_then(|a| {
            if a.len() == 3 {
                Some([
                    a[0].as_f64()? as f32,
                    a[1].as_f64()? as f32,
                    a[2].as_f64()? as f32,
                ])
            } else {
                None
            }
        });
        let p1 = cal[1].as_array().and_then(|a| {
            if a.len() == 3 {
                Some([
                    a[0].as_f64()? as f32,
                    a[1].as_f64()? as f32,
                    a[2].as_f64()? as f32,
                ])
            } else {
                None
            }
        });
        if let (Some(p0), Some(p1)) = (p0, p1) {
            opts.caliper_line = Some((p0, p1));
        }
    }

    match session.render_png(model, &opts) {
        Ok(png_bytes) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
            let model_label = model
                .or_else(|| session.default_model_key())
                .unwrap_or("scene");
            let mode_label = if opts.fit_pair.is_some() {
                "fit"
            } else if opts.section_normal.is_some() {
                "section"
            } else if opts.xray {
                "xray"
            } else {
                "studio"
            };
            let caption = format!(
                "Rendered '{}' ({}x{}, {} mode, az {:.1} deg, el {:.1} deg, {:.1} KB PNG)",
                model_label,
                opts.width,
                opts.height,
                mode_label,
                opts.azimuth_deg,
                opts.elevation_deg,
                png_bytes.len() as f64 / 1024.0
            );
            // CRITICAL for Codex & OpenCode compatibility:
            // Return image + text blocks in `content`, and OMIT `structuredContent`!
            ToolExecution {
                result: json!({
                    "content": [
                        {
                            "type": "image",
                            "data": b64,
                            "mimeType": "image/png"
                        },
                        {
                            "type": "text",
                            "text": caption
                        }
                    ]
                }),
                summary: format!("Rendered {} ({}x{} {})", model_label, opts.width, opts.height, mode_label),
                target_place: Some("parts".into()),
                target_id: Some(model_label.to_string()),
                ok: true,
                ui_event: None,
            }
        }
        Err(e) => error_execution(e.to_string(), Some("parts".into()), model.map(str::to_string)),
    }
}

// ----------------------------------------------------------------------------
// 11. bomcad_fit_check
// ----------------------------------------------------------------------------
fn tool_fit_check(session: &ProjectSession, args: &Value) -> ToolExecution {
    let solid_a = arg_str(args, &["solid_a", "host", "a"]);
    let solid_b = arg_str(args, &["solid_b", "mate", "b"]);
    let motion = arg_str(args, &["motion"]).unwrap_or("static");
    let model = arg_str(args, &["model", "model_key"]);

    let authored_all = session.fits();

    match (solid_a, solid_b) {
        (Some(a), Some(b)) => match session.compute_live_fit(model, a, b, motion) {
            Ok((computed, fit_item)) => {
                let matching_authored: Vec<_> = authored_all
                    .into_iter()
                    .filter(|f| {
                        let matches_pair = |x: &str, y: &str| {
                            (f.host_solid.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(x))
                                || f.host_material.eq_ignore_ascii_case(x))
                                && (f.mate_solid.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(y))
                                    || f.mate_material.eq_ignore_ascii_case(y))
                        };
                        matches_pair(&computed.solid_a, &computed.solid_b)
                            || matches_pair(&computed.solid_b, &computed.solid_a)
                            || matches_pair(a, b)
                            || matches_pair(b, a)
                    })
                    .collect();

                let structured = json!({
                    "computed": &computed,
                    "fit_item": &fit_item,
                    "authored_fits": &matching_authored
                });
                let text = format!(
                    "{}\nStatus: {} · Measured: {:+.3} mm · Recommended: {:.3} mm · Overlapping: {}\nPull vector: [{:.2}, {:.2}, {:.2}] ({:.1} mm) · Matching authored fits: {}",
                    computed.summary,
                    computed.status,
                    computed.measured_gap_mm,
                    computed.recommended_allowance_mm,
                    computed.overlapping,
                    computed.pull_vector[0], computed.pull_vector[1], computed.pull_vector[2],
                    computed.pull_distance_mm,
                    matching_authored.len()
                );
                let summary = format!(
                    "Fit {} <-> {}: {} ({:+.3} mm)",
                    computed.solid_a, computed.solid_b, computed.status, computed.measured_gap_mm
                );
                ok_json_execution(
                    text,
                    structured,
                    summary,
                    Some("parts".into()),
                    Some(format!("{}:{}", computed.solid_a, computed.solid_b)),
                )
            }
            Err(e) => error_execution(e.to_string(), Some("parts".into()), Some(a.to_string())),
        },
        _ => {
            let filter = solid_a.or(solid_b).map(str::to_ascii_lowercase);
            let filtered: Vec<_> = authored_all
                .into_iter()
                .filter(|f| {
                    if let Some(ref q) = filter {
                        f.id.to_ascii_lowercase().contains(q)
                            || f.title.to_ascii_lowercase().contains(q)
                            || f.host_material.to_ascii_lowercase().contains(q)
                            || f.mate_material.to_ascii_lowercase().contains(q)
                            || f.host_solid.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains(q))
                            || f.mate_solid.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains(q))
                    } else {
                        true
                    }
                })
                .collect();

            let mut lines = vec![format!("{} authored fit(s):", filtered.len())];
            for f in &filtered {
                let measured = f
                    .measured_gap_mm
                    .map(|v| format!("{v:.3} mm"))
                    .unwrap_or_else(|| "n/a".to_string());
                lines.push(format!(
                    "- [{}] {} ({} <-> {}, {}, measured {} vs {:.2} mm)",
                    f.status.to_ascii_uppercase(),
                    f.title,
                    f.host_material,
                    f.mate_material,
                    f.motion,
                    measured,
                    f.recommended_allowance_mm
                ));
            }
            let structured = json!({
                "computed": Value::Null,
                "authored_fits": &filtered
            });
            let summary = format!("Listed {} authored fits", filtered.len());
            ok_json_execution(lines.join("\n"), structured, summary, Some("parts".into()), None)
        }
    }
}

// ----------------------------------------------------------------------------
// 12. bomcad_cost_plan
// ----------------------------------------------------------------------------
fn tool_cost_plan(session: &ProjectSession, args: &Value) -> ToolExecution {
    let finish = arg_str(args, &["finish"]);
    let horizon = arg_u64(args, &["horizon", "units"]).map(|h| h as u32);
    let dash = session.cost_dashboard(finish, horizon);
    let structured = serde_json::to_value(&dash).unwrap_or_else(|_| json!({}));

    let ready_units = dash.units.iter().filter(|u| u.ready).count();
    let text = format!(
        "Cost Plan (finish: {}, horizon: {} units)\nParts: ${:.2} ({} BOM lines, {} unpriced)\nLabor: ${:.2} ({:.0} min @ ${:.2}/hr)\nUnit Cost: ${:.2} · Sale Price: ${:.2} · Contribution: ${:.2}\nPrint Time: {:.1} hr ({:.1} wall hr on {} printer(s))\nReady units on hand: {}/{} · Shortages over horizon: {}",
        dash.finish,
        dash.horizon,
        dash.parts_total_usd,
        dash.bom_line_count,
        dash.unpriced_line_count,
        dash.labor_usd,
        dash.labor_minutes,
        dash.labor_rate_per_hour,
        dash.unit_cost_usd,
        dash.sale_price_usd,
        dash.contribution_usd,
        dash.print_hours,
        dash.print_wall_hours,
        dash.printers,
        ready_units,
        dash.units.len(),
        dash.shortages_for_horizon.len()
    );
    let summary = format!(
        "Unit ${:.2} ({} shortages for {}u)",
        dash.unit_cost_usd,
        dash.shortages_for_horizon.len(),
        dash.horizon
    );
    ok_json_execution(text, structured, summary, Some("cost".into()), None)
}

// ----------------------------------------------------------------------------
// 13. bomcad_build_plan
// ----------------------------------------------------------------------------
fn tool_build_plan(session: &ProjectSession, args: &Value) -> ToolExecution {
    let material_id = arg_str(args, &["material_id", "part", "id"]);
    let quantity = arg_u64(args, &["quantity", "qty"]).unwrap_or(1).max(1) as u32;
    let finish = arg_str(args, &["finish"]);

    match session.build_plan(material_id, quantity, finish) {
        Ok(plan) => {
            let structured = serde_json::to_value(&plan).unwrap_or_else(|_| json!({}));
            let short_count = plan
                .resources_required
                .iter()
                .filter(|r| r.short.unwrap_or(0.0) > 1e-6)
                .count();
            let text = format!(
                "Build Plan: {}x {} ({}, finish: {})\nStatus: {} · Max buildable: {:?}\n{}\nWork: {:.0} attended min · {:.1} print hr\nMaterials required: {} · Resources: {} ({} short) · Gaps: {}",
                plan.quantity,
                plan.material_id,
                plan.material_name,
                plan.finish,
                plan.status,
                plan.max_buildable,
                plan.stock_summary,
                plan.attended_minutes,
                plan.print_hours,
                plan.materials_required.len(),
                plan.resources_required.len(),
                short_count,
                plan.gaps.len()
            );
            let summary = format!(
                "Build {}x {} ({})",
                plan.quantity, plan.material_id, plan.status
            );
            ok_json_execution(
                text,
                structured,
                summary,
                Some("build".into()),
                Some(plan.material_id),
            )
        }
        Err(e) => error_execution(
            e.to_string(),
            Some("build".into()),
            material_id.map(str::to_string),
        ),
    }
}

// ----------------------------------------------------------------------------
// 14. bomcad_run_checks
// ----------------------------------------------------------------------------
fn tool_run_checks(session: &ProjectSession, args: &Value) -> ToolExecution {
    let finish = arg_str(args, &["finish"]);
    let report = session.checks(finish);
    let structured = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));

    let mut lines = vec![format!(
        "Project Checks: {} passed, {} warnings, {} failures",
        report.passed, report.warnings, report.failures
    )];
    for f in &report.checks {
        lines.push(format!(
            "- [{}] ({}) {}: {}",
            f.severity.to_ascii_uppercase(),
            f.category,
            f.title,
            f.detail
        ));
    }
    let summary = format!(
        "Checks: {} pass, {} warn, {} fail",
        report.passed, report.warnings, report.failures
    );
    ok_json_execution(text_join(lines), structured, summary, Some("agent".into()), None)
}

fn text_join(lines: Vec<String>) -> String {
    lines.join("\n")
}

// ----------------------------------------------------------------------------
// 15. bomcad_open_tab
// ----------------------------------------------------------------------------
fn tool_open_tab(args: &Value) -> ToolExecution {
    let place = arg_str(args, &["place"]).map(str::to_string);
    let part = arg_str(args, &["part", "material_id", "material"]).map(str::to_string);
    let model = arg_str(args, &["model", "model_key"]).map(str::to_string);
    let view = arg_str(args, &["view", "sub_mode", "mode"]).map(str::to_string);
    let plate = arg_str(args, &["plate", "plate_id"]).map(str::to_string);
    let fit = arg_str(args, &["fit", "fit_id"]).map(str::to_string);
    let host = arg_str(args, &["host", "host_solid"]).map(str::to_string);
    let mate = arg_str(args, &["mate", "mate_solid"]).map(str::to_string);
    let change = arg_str(args, &["change", "change_id"]).map(str::to_string);
    let guide = arg_str(args, &["guide", "guide_path", "doc"]).map(str::to_string);
    let pick = arg_str(args, &["pick", "solid", "query"]).map(str::to_string);
    let layer = arg_u64(args, &["layer"]).map(|v| v as u32);
    let layer_str = layer.map(|v| v.to_string());

    let mut query_params: Vec<(&str, &str)> = Vec::new();
    if let Some(ref v) = place {
        query_params.push(("place", v));
    }
    if let Some(ref v) = part {
        query_params.push(("part", v));
    }
    if let Some(ref v) = model {
        query_params.push(("model", v));
    }
    if let Some(ref v) = view {
        query_params.push(("view", v));
    }
    if let Some(ref v) = plate {
        query_params.push(("plate", v));
    }
    if let Some(ref v) = fit {
        query_params.push(("fit", v));
    }
    if let Some(ref v) = host {
        query_params.push(("host", v));
    }
    if let Some(ref v) = mate {
        query_params.push(("mate", v));
    }
    if let Some(ref v) = change {
        query_params.push(("change", v));
    }
    if let Some(ref v) = guide {
        query_params.push(("guide", v));
    }
    if let Some(ref v) = pick {
        query_params.push(("pick", v));
    }
    if let Some(ref v) = layer_str {
        query_params.push(("layer", v));
    }

    let (app_link, universal_link) = build_open_links(&query_params);

    let target_id = part
        .clone()
        .or_else(|| plate.clone())
        .or_else(|| fit.clone())
        .or_else(|| change.clone())
        .or_else(|| guide.clone())
        .or_else(|| model.clone())
        .or_else(|| pick.clone());
    let target_place = place.clone().or_else(|| {
        if plate.is_some() || fit.is_some() || part.is_some() || model.is_some() {
            Some("parts".into())
        } else if change.is_some() {
            Some("changes".into())
        } else if guide.is_some() {
            Some("guides".into())
        } else {
            None
        }
    });

    let label = target_id
        .as_deref()
        .or(target_place.as_deref())
        .unwrap_or("workspace");
    let summary = format!("Opened {label} in BOMCAD");

    let event = AgentUiEvent {
        kind: "open_tab".to_string(),
        action: Some("open_tab".to_string()),
        tool: Some("bomcad_open_tab".to_string()),
        timestamp: Some(now_iso8601_utc()),
        summary: Some(summary.clone()),
        place: place.clone(),
        part: part.clone(),
        model: model.clone(),
        view: view.clone(),
        plate: plate.clone(),
        fit: fit.clone(),
        host: host.clone(),
        mate: mate.clone(),
        change: change.clone(),
        guide: guide.clone(),
        pick: pick.clone(),
        layer,
        deep_link: Some(app_link.clone()),
        universal_link: Some(universal_link.clone()),
        target_place: target_place.clone(),
        target_id: target_id.clone(),
        duration_ms: None,
        ok: Some(true),
    };

    let structured = json!({
        "opened": true,
        "app_link": &app_link,
        "universal_link": &universal_link,
        "event": &event
    });
    let text = format!(
        "Opened in BOMCAD: {label}\nApp link: {app_link}\nUniversal link: {universal_link}"
    );

    ToolExecution {
        result: json!({
            "content": [
                { "type": "text", "text": text }
            ],
            "structuredContent": structured
        }),
        summary,
        target_place,
        target_id,
        ok: true,
        ui_event: Some(event),
    }
}

//! `bomcad-ffi` — C-ABI static library bridging the pure-Rust BOMCAD engine
//! (`bomcad-mesh`, `bomcad-print`, `bomcad-render`, `bomcad-project`, `bomcad-mcp`)
//! to the native macOS SwiftUI + Metal desktop app and Finder Quick Look extension.
//!
//! Every exported symbol matches `crates/bomcad-ffi/include/bomcad_ffi.h` 1:1 and wraps
//! execution in `std::panic::catch_unwind` so a panic never unwinds across C/Swift.

use bomcad_mcp::{AgentUiEvent, McpServerHandle, UiEventCallback, start_http_server, stopped_status};
use bomcad_mesh::extract_feature_edges;
use bomcad_project::{ProjectSession, StockEventInput};
use bomcad_render::RenderOptions;
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex};

// ============================================================================
// C-ABI Struct Definitions (exact match with include/bomcad_ffi.h)
// ============================================================================

/// Callback invoked from the embedded MCP server thread when tools run or open tabs.
pub type BomcadUiCallback = extern "C" fn(event_json: *const c_char, user_data: *mut c_void);

struct CCallbackSlot {
    cb: BomcadUiCallback,
    user_data: usize,
}

struct ActiveMcpServer {
    handle: McpServerHandle,
    callback_slot: Arc<Mutex<Option<CCallbackSlot>>>,
}

impl ActiveMcpServer {
    fn stop(self) {
        // Clear the C callback slot BEFORE stopping so no in-flight connection can touch user_data
        // after `bomcad_mcp_stop` returns and Swift releases the retained callback box.
        if let Ok(mut guard) = self.callback_slot.lock() {
            *guard = None;
        }
        self.handle.stop();
    }
}

/// Opaque session handle owned by Swift / C callers and freed with `bomcad_free`.
pub struct BomcadSession {
    project: Arc<Mutex<ProjectSession>>,
    mcp: Mutex<Option<ActiveMcpServer>>,
}

#[repr(C)]
pub struct BomcadMeshBuffer {
    pub id: *const c_char,
    pub name: *const c_char,
    pub body_name: *const c_char,
    pub material_id: *const c_char, /* NULL if unmatched */
    pub color_rgba: [f32; 4],       /* linear RGB + alpha */
    pub roughness: f32,
    pub metalness: f32,
    pub model_matrix: [f32; 16],    /* column-major 4x4 */
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub vertices: *const f32,       /* interleaved [px, py, pz, nx, ny, nz] * vertex_count */
    pub vertex_count: u32,
    pub indices: *const u32,        /* triangle indices * index_count */
    pub index_count: u32,
    pub edge_vertices: *const f32,  /* line segments [x0,y0,z0, x1,y1,z1] * (edge_vertex_count/2) */
    pub edge_vertex_count: u32,
}

#[repr(C)]
pub struct BomcadSceneBuffers {
    pub meshes: *const BomcadMeshBuffer,
    pub mesh_count: u32,
    pub scene_min: [f32; 3],
    pub scene_max: [f32; 3],
    pub total_triangles: u32,
    pub total_vertices: u32,
    pub model_key: *const c_char,
    pub sha256: *const c_char,
    pub _internal: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BomcadRoadInstance {
    pub ax: f32,
    pub ay: f32,
    pub az: f32,
    pub bx: f32,
    pub by: f32,
    pub bz: f32,
    pub width: f32,
    pub height: f32,
    pub kind: u32, /* 0=Model, 1=Support, 2=Interface, 3=Bridge */
    pub layer: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BomcadTrackSample {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub speed: f32,
    pub layer: u32,
    pub feature_id: u32,
    pub deposited: u32,
}

#[repr(C)]
pub struct BomcadPrintBuffers {
    pub bed_width: f32,
    pub bed_depth: f32,
    pub total_seconds: f32,
    pub default_speed: f32,
    pub sample_interval: f32,
    pub first_layer: u32,
    pub last_layer: u32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub roads: *const BomcadRoadInstance,
    pub road_count: u32,
    pub track: *const BomcadTrackSample,
    pub track_count: u32,
    pub metadata_json: *const c_char,
    pub _internal: *mut c_void,
}

// Owning Rust backing storage pinned behind `_internal` so pointers remain valid until free.
struct OwnedMeshData {
    id: CString,
    name: CString,
    body_name: CString,
    material_id: Option<CString>,
    vertices: Box<[f32]>,
    indices: Box<[u32]>,
    edge_vertices: Box<[f32]>,
}

#[allow(dead_code)]
struct OwnedSceneData {
    model_key: CString,
    sha256: CString,
    meshes_backing: Vec<OwnedMeshData>,
    mesh_buffers: Box<[BomcadMeshBuffer]>,
}

#[allow(dead_code)]
struct OwnedPrintData {
    roads: Box<[BomcadRoadInstance]>,
    track: Box<[BomcadTrackSample]>,
    metadata_json: CString,
}

#[derive(Serialize)]
struct PrintMetadataJson<'a> {
    id: &'a str,
    title: &'a str,
    source_name: &'a str,
    gcode_sha256: &'a str,
    origin: [f32; 3],
    features: &'a [String],
    filament_grams: Option<f32>,
    process: &'a BTreeMap<String, String>,
    resolved_project_path: Option<&'a str>,
    resolved_slice_path: Option<&'a str>,
    resolved_stl_paths: &'a [String],
    archive_download_url: Option<&'a str>,
}

// ============================================================================
// Internal FFI Helpers
// ============================================================================

fn make_cstring(s: &str) -> CString {
    match CString::new(s) {
        Ok(c) => c,
        Err(_) => {
            let cleaned: String = s.chars().filter(|&ch| ch != '\0').collect();
            CString::new(cleaned).unwrap_or_else(|_| CString::new("").unwrap())
        }
    }
}

fn string_to_c(s: String) -> *mut c_char {
    make_cstring(&s).into_raw()
}

fn error_json_c(message: impl std::fmt::Display) -> *mut c_char {
    let payload = serde_json::json!({ "error": message.to_string() }).to_string();
    string_to_c(payload)
}

fn serialize_json_c<T: Serialize>(value: &T) -> *mut c_char {
    match serde_json::to_string(value) {
        Ok(s) => string_to_c(s),
        Err(e) => error_json_c(format!("JSON serialization failed: {e}")),
    }
}

unsafe fn opt_c_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().ok()?.trim();
    if s.is_empty() { None } else { Some(s) }
}

fn lock_project<'a>(
    session: &'a BomcadSession,
) -> std::sync::MutexGuard<'a, ProjectSession> {
    match session.project.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn vec_to_c_bytes(bytes: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    if bytes.is_empty() {
        if !out_len.is_null() {
            unsafe {
                *out_len = 0;
            }
        }
        return ptr::null_mut();
    }
    let len = bytes.len();
    let boxed: Box<[u8]> = bytes.into_boxed_slice();
    let raw_slice = Box::into_raw(boxed);
    if !out_len.is_null() {
        unsafe {
            *out_len = len;
        }
    }
    raw_slice as *mut u8
}

fn sanitize_f32_vec3(v: [f64; 3], valid: bool) -> [f32; 3] {
    if !valid {
        return [0.0; 3];
    }
    [
        if v[0].is_finite() { v[0] as f32 } else { 0.0 },
        if v[1].is_finite() { v[1] as f32 } else { 0.0 },
        if v[2].is_finite() { v[2] as f32 } else { 0.0 },
    ]
}

// ============================================================================
// Session Lifecycle
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_open_sample() -> *mut BomcadSession {
    catch_unwind(AssertUnwindSafe(|| match ProjectSession::open_sample() {
        Ok(session) => Box::into_raw(Box::new(BomcadSession {
            project: Arc::new(Mutex::new(session)),
            mcp: Mutex::new(None),
        })),
        Err(_) => ptr::null_mut(),
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_open_folder(path: *const c_char) -> *mut BomcadSession {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(path_str) = (unsafe { opt_c_str(path) }) else {
            return ptr::null_mut();
        };
        match ProjectSession::open_folder(path_str) {
            Ok(session) => Box::into_raw(Box::new(BomcadSession {
                project: Arc::new(Mutex::new(session)),
                mcp: Mutex::new(None),
            })),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_reload(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let sess = unsafe { &*session };
        let mut proj = lock_project(sess);
        match proj.reload() {
            Ok(()) => serialize_json_c(&proj.overview()),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_reload"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_free(session: *mut BomcadSession) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return;
        }
        let boxed = unsafe { Box::from_raw(session) };
        if let Ok(mut mcp_guard) = boxed.mcp.lock()
            && let Some(active) = mcp_guard.take()
        {
            active.stop();
        }
        drop(boxed);
    }));
}

// ============================================================================
// JSON Queries
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_overview_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.overview())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_overview_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_parts_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.parts())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_parts_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_changes_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.changes())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_changes_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_guides_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.guides())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_guides_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_cost_json(
    session: *mut BomcadSession,
    finish: *const c_char,
    horizon: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let finish_opt = unsafe { opt_c_str(finish) };
        let horizon_opt = if horizon == 0 { None } else { Some(horizon) };
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.cost_dashboard(finish_opt, horizon_opt))
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_cost_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_build_json(
    session: *mut BomcadSession,
    material_id: *const c_char,
    quantity: u32,
    finish: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let mat_opt = unsafe { opt_c_str(material_id) };
        let finish_opt = unsafe { opt_c_str(finish) };
        let proj = lock_project(unsafe { &*session });
        match proj.build_plan(mat_opt, quantity.max(1), finish_opt) {
            Ok(plan) => serialize_json_c(&plan),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_build_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_plates_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.plates())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_plates_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_get_fits_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.fits())
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_get_fits_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_compute_fit_json(
    session: *mut BomcadSession,
    model_key: *const c_char,
    solid_a: *const c_char,
    solid_b: *const c_char,
    motion: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let model_opt = unsafe { opt_c_str(model_key) };
        let Some(a) = (unsafe { opt_c_str(solid_a) }) else {
            return error_json_c("Missing solid_a parameter");
        };
        let Some(b) = (unsafe { opt_c_str(solid_b) }) else {
            return error_json_c("Missing solid_b parameter");
        };
        let motion_str = unsafe { opt_c_str(motion) }.unwrap_or("static");

        let proj = lock_project(unsafe { &*session });
        match proj.compute_live_fit(model_opt, a, b, motion_str) {
            Ok((computed, _item)) => serialize_json_c(&computed),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_compute_fit_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_pick_ray_json(
    session: *mut BomcadSession,
    model_key: *const c_char,
    ox: f32,
    oy: f32,
    oz: f32,
    dx: f32,
    dy: f32,
    dz: f32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let model_opt = unsafe { opt_c_str(model_key) };
        let proj = lock_project(unsafe { &*session });
        match proj.raycast(
            model_opt,
            [ox as f64, oy as f64, oz as f64],
            [dx as f64, dy as f64, dz as f64],
            &[],
        ) {
            Ok(Some(hit)) => serialize_json_c(&hit),
            Ok(None) => string_to_c("null".to_string()),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_pick_ray_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_section_json(
    session: *mut BomcadSession,
    model_key: *const c_char,
    nx: f32,
    ny: f32,
    nz: f32,
    offset_mm: f32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let model_opt = unsafe { opt_c_str(model_key) };
        let proj = lock_project(unsafe { &*session });
        match proj.section(model_opt, [nx as f64, ny as f64, nz as f64], offset_mm as f64) {
            Ok(sec) => serialize_json_c(&sec),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_section_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_search_json(
    session: *mut BomcadSession,
    query: *const c_char,
    category: *const c_char,
    limit: u32,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let q = unsafe { opt_c_str(query) }.unwrap_or("");
        let cat_opt = unsafe { opt_c_str(category) };
        let lim = if limit == 0 { 50 } else { limit as usize };
        let proj = lock_project(unsafe { &*session });

        let has_cat = cat_opt.is_some_and(|c| !c.eq_ignore_ascii_case("all"));
        let mut resp = proj.search(q, if has_cat { 200 } else { lim });
        if let Some(cat) = cat_opt
            && !cat.eq_ignore_ascii_case("all")
        {
            let cat_lower = cat.to_ascii_lowercase();
            resp.hits.retain(|h| {
                h.item_type.to_ascii_lowercase().contains(&cat_lower)
                    || h.category.to_ascii_lowercase().contains(&cat_lower)
                    || h.badge.to_ascii_lowercase().contains(&cat_lower)
            });
            resp.total = resp.hits.len();
            resp.hits.truncate(lim);
        }
        serialize_json_c(&resp)
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_search_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_run_checks_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let proj = lock_project(unsafe { &*session });
        serialize_json_c(&proj.checks(None))
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_run_checks_json"))
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_record_stock_event_json(
    session: *mut BomcadSession,
    event_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return error_json_c("Null session pointer");
        }
        let Some(raw) = (unsafe { opt_c_str(event_json) }) else {
            return error_json_c("Missing event_json payload");
        };
        let input: StockEventInput = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => return error_json_c(format!("Invalid stock event JSON: {e}")),
        };
        let mut proj = lock_project(unsafe { &*session });
        match proj.record_stock_event(&input) {
            Ok(res) => serialize_json_c(&res),
            Err(e) => error_json_c(e),
        }
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_record_stock_event_json"))
}

// ============================================================================
// GPU Scene & Print Playback Buffers
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_load_scene(
    session: *mut BomcadSession,
    model_key: *const c_char,
) -> *mut BomcadSceneBuffers {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return ptr::null_mut();
        }
        let key_opt = unsafe { opt_c_str(model_key) };
        let proj = lock_project(unsafe { &*session });
        let Ok(scene) = proj.load_scene(key_opt) else {
            return ptr::null_mut();
        };

        let mut meshes_backing: Vec<OwnedMeshData> = Vec::with_capacity(scene.solids.len());
        let mut mesh_buffers: Vec<BomcadMeshBuffer> = Vec::with_capacity(scene.solids.len());

        for solid in &scene.solids {
            let v_count = solid.positions.len();
            let mut interleaved = Vec::with_capacity(v_count * 6);
            for i in 0..v_count {
                let p = solid.positions[i];
                let n = solid.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
                interleaved.extend_from_slice(&[p[0], p[1], p[2], n[0], n[1], n[2]]);
            }
            let vertices = interleaved.into_boxed_slice();
            let indices = solid.indices.clone().into_boxed_slice();

            let edge_pts = extract_feature_edges(solid, 30.0);
            let edge_vertex_count = edge_pts.len() as u32;
            let mut edge_flat = Vec::with_capacity(edge_pts.len() * 3);
            for pt in edge_pts {
                edge_flat.extend_from_slice(&pt);
            }
            let edge_vertices = edge_flat.into_boxed_slice();

            let resolved_mat = solid
                .material_id
                .clone()
                .or_else(|| proj.resolve_solid_material(&scene.model_key, &solid.name));

            let owned = OwnedMeshData {
                id: make_cstring(&solid.id),
                name: make_cstring(&solid.name),
                body_name: make_cstring(&solid.body_name),
                material_id: resolved_mat.as_deref().map(make_cstring),
                vertices,
                indices,
                edge_vertices,
            };

            let cols = solid.transform.to_cols_array();
            let model_matrix = [
                cols[0] as f32,
                cols[1] as f32,
                cols[2] as f32,
                cols[3] as f32,
                cols[4] as f32,
                cols[5] as f32,
                cols[6] as f32,
                cols[7] as f32,
                cols[8] as f32,
                cols[9] as f32,
                cols[10] as f32,
                cols[11] as f32,
                cols[12] as f32,
                cols[13] as f32,
                cols[14] as f32,
                cols[15] as f32,
            ];

            let bounds_valid = solid.bounds.is_valid();
            let buf = BomcadMeshBuffer {
                id: owned.id.as_ptr(),
                name: owned.name.as_ptr(),
                body_name: owned.body_name.as_ptr(),
                material_id: owned
                    .material_id
                    .as_ref()
                    .map_or(ptr::null(), |c| c.as_ptr()),
                color_rgba: solid.color,
                roughness: solid.finish.roughness,
                metalness: solid.finish.metalness,
                model_matrix,
                bounds_min: sanitize_f32_vec3(solid.bounds.min, bounds_valid),
                bounds_max: sanitize_f32_vec3(solid.bounds.max, bounds_valid),
                vertices: if v_count > 0 {
                    owned.vertices.as_ptr()
                } else {
                    ptr::null()
                },
                vertex_count: v_count as u32,
                indices: if !owned.indices.is_empty() {
                    owned.indices.as_ptr()
                } else {
                    ptr::null()
                },
                index_count: owned.indices.len() as u32,
                edge_vertices: if edge_vertex_count > 0 {
                    owned.edge_vertices.as_ptr()
                } else {
                    ptr::null()
                },
                edge_vertex_count,
            };

            meshes_backing.push(owned);
            mesh_buffers.push(buf);
        }

        let model_key_c = make_cstring(&scene.model_key);
        let sha256_c = make_cstring(&scene.sha256);
        let mesh_buffers_boxed = mesh_buffers.into_boxed_slice();
        let mesh_count = mesh_buffers_boxed.len() as u32;
        let meshes_ptr = if mesh_count > 0 {
            mesh_buffers_boxed.as_ptr()
        } else {
            ptr::null()
        };
        let model_key_ptr = model_key_c.as_ptr();
        let sha256_ptr = sha256_c.as_ptr();

        let owned_scene = Box::new(OwnedSceneData {
            model_key: model_key_c,
            sha256: sha256_c,
            meshes_backing,
            mesh_buffers: mesh_buffers_boxed,
        });
        let internal_ptr = Box::into_raw(owned_scene) as *mut c_void;

        let scene_valid = scene.bounds.is_valid();
        let scene_buffers = Box::new(BomcadSceneBuffers {
            meshes: meshes_ptr,
            mesh_count,
            scene_min: sanitize_f32_vec3(scene.bounds.min, scene_valid),
            scene_max: sanitize_f32_vec3(scene.bounds.max, scene_valid),
            total_triangles: scene.total_triangles() as u32,
            total_vertices: scene.total_vertices() as u32,
            model_key: model_key_ptr,
            sha256: sha256_ptr,
            _internal: internal_ptr,
        });
        Box::into_raw(scene_buffers)
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_scene_free(scene: *mut BomcadSceneBuffers) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if scene.is_null() {
            return;
        }
        let scene_box = unsafe { Box::from_raw(scene) };
        if !scene_box._internal.is_null() {
            let _owned = unsafe { Box::from_raw(scene_box._internal as *mut OwnedSceneData) };
        }
        drop(scene_box);
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_load_print_playback(
    session: *mut BomcadSession,
    plate_or_material_id: *const c_char,
) -> *mut BomcadPrintBuffers {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return ptr::null_mut();
        }
        let Some(id_str) = (unsafe { opt_c_str(plate_or_material_id) }) else {
            return ptr::null_mut();
        };
        let proj = lock_project(unsafe { &*session });
        let Ok(pb) = proj.load_playback(id_str) else {
            return ptr::null_mut();
        };

        let roads: Box<[BomcadRoadInstance]> = pb
            .roads
            .iter()
            .map(|r| BomcadRoadInstance {
                ax: r.ax,
                ay: r.ay,
                az: r.az,
                bx: r.bx,
                by: r.by,
                bz: r.bz,
                width: r.width,
                height: r.height,
                kind: r.kind as u32,
                layer: r.layer,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();

        let track: Box<[BomcadTrackSample]> = pb
            .track
            .iter()
            .map(|t| BomcadTrackSample {
                x: t.x,
                y: t.y,
                z: t.z,
                speed: t.speed,
                layer: t.layer,
                feature_id: t.feature_id,
                deposited: t.deposited,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();

        let meta = PrintMetadataJson {
            id: &pb.id,
            title: &pb.title,
            source_name: &pb.source_name,
            gcode_sha256: &pb.gcode_sha256,
            origin: pb.origin,
            features: &pb.features,
            filament_grams: pb.filament_grams,
            process: &pb.process,
            resolved_project_path: pb.resolved_project_path.as_deref(),
            resolved_slice_path: pb.resolved_slice_path.as_deref(),
            resolved_stl_paths: &pb.resolved_stl_paths,
            archive_download_url: pb.archive_download_url.as_deref(),
        };
        let meta_str = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_string());
        let metadata_c = make_cstring(&meta_str);

        let road_count = roads.len() as u32;
        let roads_ptr = if road_count > 0 {
            roads.as_ptr()
        } else {
            ptr::null()
        };
        let track_count = track.len() as u32;
        let track_ptr = if track_count > 0 {
            track.as_ptr()
        } else {
            ptr::null()
        };
        let meta_ptr = metadata_c.as_ptr();

        let owned = Box::new(OwnedPrintData {
            roads,
            track,
            metadata_json: metadata_c,
        });
        let internal_ptr = Box::into_raw(owned) as *mut c_void;

        let out = Box::new(BomcadPrintBuffers {
            bed_width: pb.bed_width,
            bed_depth: pb.bed_depth,
            total_seconds: pb.total_seconds,
            default_speed: pb.default_speed,
            sample_interval: pb.sample_interval,
            first_layer: pb.first_layer,
            last_layer: pb.last_layer,
            bounds_min: pb.bounds_min,
            bounds_max: pb.bounds_max,
            roads: roads_ptr,
            road_count,
            track: track_ptr,
            track_count,
            metadata_json: meta_ptr,
            _internal: internal_ptr,
        });
        Box::into_raw(out)
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_print_free(print_buf: *mut BomcadPrintBuffers) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if print_buf.is_null() {
            return;
        }
        let buf_box = unsafe { Box::from_raw(print_buf) };
        if !buf_box._internal.is_null() {
            let _owned = unsafe { Box::from_raw(buf_box._internal as *mut OwnedPrintData) };
        }
        drop(buf_box);
    }));
}

// ============================================================================
// Headless PNG Rendering, Quick Look & Memory Free Helpers
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_render_png(
    session: *mut BomcadSession,
    model_key: *const c_char,
    options_json: *const c_char,
    out_len: *mut usize,
) -> *mut u8 {
    catch_unwind(AssertUnwindSafe(|| {
        if !out_len.is_null() {
            unsafe {
                *out_len = 0;
            }
        }
        if session.is_null() {
            return ptr::null_mut();
        }
        let key_opt = unsafe { opt_c_str(model_key) };
        let opts: RenderOptions = match unsafe { opt_c_str(options_json) } {
            Some(raw) => serde_json::from_str(raw).unwrap_or_default(),
            None => RenderOptions::default(),
        };
        let proj = lock_project(unsafe { &*session });
        match proj.render_png(key_opt, &opts) {
            Ok(bytes) => vec_to_c_bytes(bytes, out_len),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_quicklook_png(
    file_path: *const c_char,
    width: u32,
    height: u32,
    out_len: *mut usize,
) -> *mut u8 {
    catch_unwind(AssertUnwindSafe(|| {
        if !out_len.is_null() {
            unsafe {
                *out_len = 0;
            }
        }
        let Some(path_str) = (unsafe { opt_c_str(file_path) }) else {
            return ptr::null_mut();
        };
        let lower = path_str.to_ascii_lowercase();
        if lower.ends_with(".gcode.3mf") || lower.ends_with(".gcode") {
            return ptr::null_mut();
        }
        match bomcad_render::render_quicklook_png(Path::new(path_str), width, height) {
            Ok(bytes) => vec_to_c_bytes(bytes, out_len),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_bytes_free(ptr: *mut u8, len: usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ptr.is_null() || len == 0 {
            return;
        }
        let slice_ptr = ptr::slice_from_raw_parts_mut(ptr, len);
        let _ = unsafe { Box::from_raw(slice_ptr) };
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_string_free(ptr: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ptr.is_null() {
            return;
        }
        let _ = unsafe { CString::from_raw(ptr) };
    }));
}

// ============================================================================
// Embedded Streamable HTTP MCP Server (127.0.0.1)
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_mcp_start(
    session: *mut BomcadSession,
    port: u16,
    callback: Option<BomcadUiCallback>,
    user_data: *mut c_void,
) -> u16 {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return 0;
        }
        let sess = unsafe { &*session };

        // Stop any existing server first.
        if let Ok(mut guard) = sess.mcp.lock()
            && let Some(prev) = guard.take()
        {
            prev.stop();
        }

        let cb_slot: Arc<Mutex<Option<CCallbackSlot>>> = Arc::new(Mutex::new(callback.map(|cb| {
            CCallbackSlot {
                cb,
                user_data: user_data as usize,
            }
        })));

        let ui_callback: Option<UiEventCallback> = if callback.is_some() {
            let slot_ref = Arc::clone(&cb_slot);
            Some(Arc::new(move |event: &AgentUiEvent| {
                let Ok(json_str) = serde_json::to_string(event) else {
                    return;
                };
                let cstr = make_cstring(&json_str);
                // Hold the slot mutex during callback invocation so `bomcad_mcp_stop` cannot
                // clear/invalidate `user_data` while the trampoline is executing.
                if let Ok(guard) = slot_ref.lock()
                    && let Some(ref slot) = *guard
                {
                    (slot.cb)(cstr.as_ptr(), slot.user_data as *mut c_void);
                }
            }))
        } else {
            None
        };

        match start_http_server(Arc::clone(&sess.project), port, ui_callback) {
            Ok(handle) => {
                let bound_port = handle.port();
                if let Ok(mut guard) = sess.mcp.lock() {
                    *guard = Some(ActiveMcpServer {
                        handle,
                        callback_slot: cb_slot,
                    });
                }
                bound_port
            }
            Err(_) => 0,
        }
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_mcp_stop(session: *mut BomcadSession) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return;
        }
        let sess = unsafe { &*session };
        if let Ok(mut guard) = sess.mcp.lock()
            && let Some(active) = guard.take()
        {
            active.stop();
        }
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_mcp_status_json(session: *mut BomcadSession) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return serialize_json_c(&stopped_status());
        }
        let sess = unsafe { &*session };
        let status = match sess.mcp.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(active) => active.handle.status(),
                None => stopped_status(),
            },
            Err(_) => stopped_status(),
        };
        serialize_json_c(&status)
    }))
    .unwrap_or_else(|_| error_json_c("Internal panic during bomcad_mcp_status_json"))
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    unsafe fn take_c_string(ptr: *mut c_char) -> String {
        assert!(!ptr.is_null(), "expected non-null C string");
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .expect("valid UTF-8 C string")
            .to_string();
        bomcad_string_free(ptr);
        s
    }

    #[test]
    fn ffi_sample_overview_queries_and_free() {
        let sess = bomcad_open_sample();
        assert!(!sess.is_null(), "bomcad_open_sample must succeed");

        let ov_raw = unsafe { take_c_string(bomcad_get_overview_json(sess)) };
        let ov: Value = serde_json::from_str(&ov_raw).expect("parse overview JSON");
        assert_eq!(ov["name"], "Bench Valve Module (BVM-0001)");
        assert_eq!(ov["is_sample"], true);
        assert!(ov["stats"]["materials_count"].as_u64().unwrap_or(0) >= 10);

        let parts_raw = unsafe { take_c_string(bomcad_get_parts_json(sess)) };
        let parts: Value = serde_json::from_str(&parts_raw).expect("parse parts JSON");
        assert!(parts["materials"].as_array().unwrap().len() >= 10);

        let cost_raw = unsafe { take_c_string(bomcad_get_cost_json(sess, ptr::null(), 5)) };
        let cost: Value = serde_json::from_str(&cost_raw).expect("parse cost JSON");
        assert!(cost["unit_cost_usd"].as_f64().unwrap_or(0.0) > 100.0);

        let checks_raw = unsafe { take_c_string(bomcad_run_checks_json(sess)) };
        let checks: Value = serde_json::from_str(&checks_raw).expect("parse checks JSON");
        assert!(checks["passed"].as_u64().unwrap_or(0) > 0);

        let q = CString::new("manifold").unwrap();
        let search_raw = unsafe { take_c_string(bomcad_search_json(sess, q.as_ptr(), ptr::null(), 10)) };
        let search: Value = serde_json::from_str(&search_raw).expect("parse search JSON");
        assert!(search["total"].as_u64().unwrap_or(0) > 0);

        bomcad_free(sess);
    }

    #[test]
    fn ffi_load_scene_packs_meshes_and_edges() {
        let sess = bomcad_open_sample();
        assert!(!sess.is_null());

        let model = CString::new("bench-valve-module").unwrap();
        let scene_ptr = bomcad_load_scene(sess, model.as_ptr());
        assert!(!scene_ptr.is_null(), "bomcad_load_scene must succeed");

        unsafe {
            let scene = &*scene_ptr;
            assert_eq!(scene.mesh_count, 12);
            assert!(scene.total_triangles > 500);
            assert!(scene.total_vertices > 500);
            assert!(!scene.meshes.is_null());
            let key = CStr::from_ptr(scene.model_key).to_str().unwrap();
            assert_eq!(key, "bench-valve-module");

            let meshes = std::slice::from_raw_parts(scene.meshes, scene.mesh_count as usize);
            let mut found_manifold = false;
            for m in meshes {
                assert!(m.vertex_count > 0);
                assert!(m.index_count > 0);
                assert!(!m.vertices.is_null());
                assert!(!m.indices.is_null());
                let name = CStr::from_ptr(m.name).to_str().unwrap();
                if name != "oring-primary" {
                    assert!(m.edge_vertex_count >= 2);
                    assert!(!m.edge_vertices.is_null());
                }
                if name == "manifold-block" {
                    found_manifold = true;
                    assert!(!m.material_id.is_null());
                    let mat = CStr::from_ptr(m.material_id).to_str().unwrap();
                    assert_eq!(mat, "BVM-0002");
                }
            }
            assert!(found_manifold, "expected manifold-block in sample scene");
        }

        bomcad_scene_free(scene_ptr);
        bomcad_free(sess);
    }

    #[test]
    fn ffi_load_print_playback_packs_roads_and_metadata() {
        let sess = bomcad_open_sample();
        assert!(!sess.is_null());

        let mat_id = CString::new("BVM-0005").unwrap();
        let pb_ptr = bomcad_load_print_playback(sess, mat_id.as_ptr());
        assert!(!pb_ptr.is_null(), "bomcad_load_print_playback must succeed");

        unsafe {
            let pb = &*pb_ptr;
            assert!(pb.road_count > 0);
            assert!(pb.track_count > 0);
            assert!(!pb.roads.is_null());
            assert!(!pb.track.is_null());
            assert!(!pb.metadata_json.is_null());
            let meta_str = CStr::from_ptr(pb.metadata_json).to_str().unwrap();
            let meta: Value = serde_json::from_str(meta_str).expect("valid metadata JSON");
            assert!(meta["title"].as_str().is_some_and(|s| !s.is_empty()));
        }

        bomcad_print_free(pb_ptr);
        bomcad_free(sess);
    }

    #[test]
    fn ffi_render_png_and_mcp_lifecycle() {
        let sess = bomcad_open_sample();
        assert!(!sess.is_null());

        let opts = CString::new(r#"{"width":120,"height":90,"xray":false}"#).unwrap();
        let mut out_len: usize = 0;
        let png_ptr = bomcad_render_png(sess, ptr::null(), opts.as_ptr(), &mut out_len);
        assert!(!png_ptr.is_null());
        assert!(out_len > 32);
        unsafe {
            let slice = std::slice::from_raw_parts(png_ptr, out_len);
            assert_eq!(&slice[..8], b"\x89PNG\r\n\x1a\n");
        }
        bomcad_bytes_free(png_ptr, out_len);

        // Start & stop embedded MCP server over FFI
        let port = bomcad_mcp_start(sess, 0, None, ptr::null_mut());
        assert!(port > 0);
        let st_raw = unsafe { take_c_string(bomcad_mcp_status_json(sess)) };
        let st: Value = serde_json::from_str(&st_raw).expect("parse MCP status JSON");
        assert_eq!(st["running"], true);
        assert_eq!(st["port"], port);

        bomcad_mcp_stop(sess);
        let st_stopped = unsafe { take_c_string(bomcad_mcp_status_json(sess)) };
        let st2: Value = serde_json::from_str(&st_stopped).expect("parse stopped MCP status");
        assert_eq!(st2["running"], false);

        bomcad_free(sess);
    }

    #[test]
    fn ffi_null_pointers_are_safe() {
        bomcad_free(ptr::null_mut());
        bomcad_scene_free(ptr::null_mut());
        bomcad_print_free(ptr::null_mut());
        bomcad_string_free(ptr::null_mut());
        bomcad_bytes_free(ptr::null_mut(), 0);
        bomcad_mcp_stop(ptr::null_mut());
        assert_eq!(bomcad_mcp_start(ptr::null_mut(), 0, None, ptr::null_mut()), 0);
        assert!(bomcad_load_scene(ptr::null_mut(), ptr::null()).is_null());
        assert!(bomcad_load_print_playback(ptr::null_mut(), ptr::null()).is_null());
    }
}

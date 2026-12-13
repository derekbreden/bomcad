//! Read-only project views. Requests identify catalog parts, never files.
mod materials;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Query, State, rejection::QueryRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use axum::{Json, Router};
use bomcad_erp_core::Permission;
use bomcad_print::{PrintFile, Toolpath};
use bomcad_project::{Part, catalog, config, glob};
use bomcad_query::{Prepared, geometry};
use bomcad_scene::Format;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::AppState;
use crate::ops_api::safe_join_under;
use crate::rbac::{authorize_any_company, extract_actor_for_state};
use crate::routes::{err_json, ok_json};

type Failure = (StatusCode, Json<Value>);
pub(crate) type Reply = Result<Response, Failure>;

pub(crate) fn attach(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/engineering", read_project(manifest))
        .route("/api/engineering/model", read_project(model))
        .route("/api/engineering/fit", read_project(fit))
        .route("/api/engineering/print", read_project(print))
        .route("/api/engineering/materials", read_project(materials::plan))
        .route(
            "/api/engineering/review",
            read_project(crate::review::review),
        )
}

fn read_project<Q: DeserializeOwned + Send + 'static>(
    read: fn(&Project, Q) -> Reply,
) -> MethodRouter<AppState> {
    get(
        move |State(state): State<AppState>,
              headers: HeaderMap,
              query: Result<Query<Q>, QueryRejection>| async move {
            let reply = tokio::task::spawn_blocking(move || {
                check_access(&state, &headers)?;
                let Query(q) = query.map_err(|_| {
                    err_json(StatusCode::BAD_REQUEST, "Invalid engineering request.")
                })?;
                read(&Project::open(&state)?, q)
            })
            .await
            .unwrap_or_else(|_| {
                Err(err_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not read the project.",
                ))
            });
            ([(header::CACHE_CONTROL, "no-store")], reply)
        },
    )
}

pub(crate) fn check_access(state: &AppState, headers: &HeaderMap) -> Result<(), Failure> {
    let actor = extract_actor_for_state(headers, state).map_err(|(s, msg)| err_json(s, msg))?;
    let snapshot = &state.inner.snapshot;
    let store = state.store();
    let known = snapshot.known_companies(&*store);
    let allowed = authorize_any_company(
        &actor,
        Permission::ReadAll,
        &known,
        &snapshot.default_company(&*store),
    )
    .map_err(|(s, msg)| err_json(s, msg))?;

    // CAD scenes span the project; there is no solid-to-company or plant mapping.
    if !actor.allowed_plants.is_empty()
        || allowed.len() < known.len()
        || (known.is_empty() && !actor.allowed_companies.is_empty())
        || state
            .inner
            .workspace
            .join("vault.json")
            .symlink_metadata()
            .is_ok()
    {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Engineering requires access to the whole project.",
        ));
    }
    Ok(())
}

const CATALOG_LIMIT: u64 = 8 << 20;
const ASSET_LIMIT: u64 = 64 << 20;

pub(crate) fn project_file(root: &Path, file: &str, limit: u64) -> Option<PathBuf> {
    if file
        .split('/')
        .any(|part| part.starts_with('.') || part.is_empty())
        || file.contains('\\')
    {
        return None;
    }
    let path = safe_join_under(root, file)?;
    let meta = path.symlink_metadata().ok()?;
    (path == root.join(file) && meta.is_file() && meta.len() <= limit).then_some(path)
}

fn invalid_project() -> Failure {
    err_json(
        StatusCode::UNPROCESSABLE_ENTITY,
        "The project configuration or parts catalog could not be read.",
    )
}

pub(crate) struct Project<'a> {
    pub(crate) root: &'a Path,
    pub(crate) name: String,
    pub(crate) catalog: catalog::Catalog,
    pub(crate) config: config::Config,
}

impl<'a> Project<'a> {
    pub(crate) fn open(state: &'a AppState) -> Result<Self, Failure> {
        let root = &state.inner.workspace;
        let read = |file: &str| {
            let path = project_file(root, file, CATALOG_LIMIT).ok_or_else(invalid_project)?;
            fs::read_to_string(path).map_err(|_| invalid_project())
        };
        let missing = |file: &str| {
            root.join(file)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        let config = if missing(config::FILE) {
            config::Config::default()
        } else {
            let (config, problems) = config::read(&read(config::FILE)?);
            if !problems.is_empty() {
                return Err(invalid_project());
            }
            config
        };
        let name = config
            .name
            .clone()
            .unwrap_or_else(|| state.inner.snapshot.workspace_name.clone());
        let file = config.parts_file.as_ref().ok_or_else(invalid_project)?;
        let catalog = if file.is_none() && missing("parts.json") {
            catalog::Catalog::default()
        } else {
            let path = file.as_deref().unwrap_or("parts.json");
            if !path.ends_with(".json") {
                return Err(invalid_project());
            }
            let base = config.parts_base.as_deref().ok_or_else(invalid_project)?;
            let (catalog, problems) = catalog::read(&read(path)?, path, base);
            let mut catalog = catalog.ok_or_else(invalid_project)?;
            if !problems.is_empty()
                || !catalog::units(&mut catalog, path).is_empty()
                || !catalog::integrity(&catalog, path).is_empty()
            {
                return Err(invalid_project());
            }
            catalog
        };
        Ok(Self {
            root,
            name,
            catalog,
            config,
        })
    }

    fn roots(&self) -> Vec<&str> {
        if let Some(roots) = &self.catalog.roots {
            return roots.iter().map(|(id, _)| id.as_str()).collect();
        }
        let children: BTreeSet<_> = self
            .catalog
            .parts
            .iter()
            .flat_map(|p| p.bom.iter().map(|i| i.part.as_str()))
            .collect();
        self.catalog
            .parts
            .iter()
            .map(|p| p.id.as_str())
            .filter(|id| !children.contains(id))
            .collect()
    }

    fn part(&self, id: &str) -> Result<&Part, Failure> {
        self.catalog
            .parts
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Part not found in this project."))
    }

    fn plate(&self, part: &Part) -> Option<(PrintFile, u32)> {
        part.prints.iter().find_map(|p| {
            if !p.file.starts_with("prints/")
                || !(p.file.ends_with(".gcode") || p.file.ends_with(".gcode.3mf"))
            {
                return None;
            }
            let path = project_file(self.root, &p.file, ASSET_LIMIT)?;
            let print = PrintFile::open(&path).ok()?;
            (print.plate(p.plate).ok()?.bytes <= ASSET_LIMIT).then_some((print, p.plate))
        })
    }

    fn models(&self) -> BTreeMap<&str, Selection> {
        let mut scenes = BTreeMap::new();
        let mut models = BTreeMap::new();
        for part in &self.catalog.parts {
            for model in &part.models {
                let scene = scenes.entry(&model.file).or_insert_with(|| {
                    if !model.file.starts_with("cad/") || !model.file.ends_with(".mesh") {
                        return None;
                    }
                    let path = project_file(self.root, &model.file, ASSET_LIMIT)?;
                    let names = flat_names(File::open(&path).ok()?)?;
                    Some(Arc::new(SceneInfo { path, names }))
                });
                let Some(scene) = scene else { continue };
                let solids = if model.solids.is_empty() {
                    scene.names.clone()
                } else {
                    matching(&scene.names, &model.solids)
                };
                if !solids.is_empty() {
                    models.insert(
                        part.id.as_str(),
                        Selection {
                            scene: scene.clone(),
                            solids,
                        },
                    );
                    break;
                }
            }
        }
        // Items without a web model can have explicitly named geometry in an assembly.
        for parent in &self.catalog.parts {
            let Some(assembly) = models.get(parent.id.as_str()).cloned() else {
                continue;
            };
            for row in &parent.bom {
                if row.solids.is_empty() || models.contains_key(row.part.as_str()) {
                    continue;
                }
                let solids = matching(&assembly.solids, &row.solids);
                if !solids.is_empty() {
                    models.insert(
                        row.part.as_str(),
                        Selection {
                            scene: assembly.scene.clone(),
                            solids,
                        },
                    );
                }
            }
        }
        models
    }

    fn model_bytes(&self, part: &str) -> Result<Vec<u8>, Failure> {
        self.part(part)?;
        let models = self.models();
        let selection = models
            .get(part)
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "This part has no linked 3D view."))?;
        let bytes = fs::read(&selection.scene.path).map_err(|_| invalid_model())?;
        if flat_names(&bytes[..]).as_ref() != Some(&selection.scene.names) {
            return Err(invalid_model());
        }
        Ok(bytes)
    }
}

struct SceneInfo {
    path: PathBuf,
    names: Vec<String>,
}

#[derive(Clone)]
struct Selection {
    scene: Arc<SceneInfo>,
    solids: Vec<String>,
}

// Only flat scenes are self-contained. Shared payloads (v4) can reference assets
// outside the workspace, so check the header before any geometry decoding.
fn flat_names(mut reader: impl Read) -> Option<Vec<String>> {
    let mut len = [0; 4];
    reader.read_exact(&mut len).ok()?;
    let len = u32::from_le_bytes(len) as usize;
    if len > CATALOG_LIMIT as usize || len % 4 != 0 {
        return None;
    }
    let mut header = vec![0; len];
    reader.read_exact(&mut header).ok()?;
    let header: Value = serde_json::from_slice(&header).ok()?;
    if !matches!(header["v"].as_u64(), Some(2 | 3)) {
        return None;
    }
    header["meshes"]
        .as_array()?
        .iter()
        .map(|solid| solid["name"].as_str().map(str::to_owned))
        .collect()
}

fn invalid_model() -> Failure {
    err_json(
        StatusCode::UNPROCESSABLE_ENTITY,
        "The linked 3D model could not be read.",
    )
}

fn matching(names: &[String], patterns: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| patterns.iter().any(|p| glob(p, name)))
        .cloned()
        .collect()
}

fn named_fits(
    project: &Project,
    scene: &SceneInfo,
    models: &BTreeMap<&str, Selection>,
) -> Vec<Value> {
    let resolve = |side: &[String]| {
        let names = if let [id] = side
            && project.part(id).is_ok()
        {
            let selected = models.get(id.as_str())?;
            if selected.scene.path != scene.path {
                return None;
            }
            selected.solids.clone()
        } else {
            matching(&scene.names, side)
        };
        let [name] = names.as_slice() else {
            return None;
        };
        Some(name.clone())
    };
    project
        .config
        .fits
        .iter()
        .filter_map(|spec| {
            if let Some(key) = spec.scene.as_ref().or(project.config.scene.as_ref()) {
                let file = &project
                    .config
                    .scenes
                    .iter()
                    .find(|entry| &entry.name == key)?
                    .path;
                if scene.path != project.root.join(file) {
                    return None;
                }
            }
            let a = resolve(&spec.a)?;
            let b = resolve(&spec.b)?;
            (a != b).then(|| json!({"name":spec.name.as_ref().unwrap_or(&spec.id), "a":a, "b":b}))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {}

fn manifest(project: &Project, _: Manifest) -> Reply {
    let models = project.models();
    let parts = project.catalog.parts.iter().map(|part| {
        let selection = models.get(part.id.as_str());
        let solids = selection.map_or(&[][..], |s| s.solids.as_slice());
        let scene = selection.map_or(&[][..], |s| s.scene.names.as_slice());
        let fits = selection.map(|s| named_fits(project, &s.scene, &models)).unwrap_or_default();
        let bom = part.bom.iter().map(|row| json!({
            "part": row.part, "quantity": row.quantity, "unit": row.unit, "solids": matching(solids, &row.solids)
        })).collect::<Vec<_>>();
        json!({
            "id": part.id, "name": part.name, "kind": part.kind.name(), "description": part.description,
            "unit": part.unit, "model_url": selection.map(|_| format!("/api/engineering/model?part={}", part.id)),
            "solids": solids, "scene_solids": scene, "fits":fits, "bom": bom, "print": project.plate(part).is_some()
        })
    }).collect::<Vec<_>>();
    Ok(
        ok_json(json!({"project": project.name, "roots": project.roots(), "parts": parts}))?
            .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    part: String,
}

fn model(project: &Project, q: Model) -> Reply {
    let bytes = project.model_bytes(&q.part)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fit {
    part: String,
    a: String,
    b: String,
}

fn fit(project: &Project, q: Fit) -> Reply {
    if q.a == q.b {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Choose two different solids.",
        ));
    }
    let bytes = project.model_bytes(&q.part)?;
    let scene = bomcad_io::decode(&bytes, Format::Payload, &Default::default(), None)
        .map_err(|_| invalid_model())?;
    let prepared = Prepared::new(Arc::new(scene));
    let mesh = |name: &str| {
        let mut matches = prepared
            .names()
            .iter()
            .enumerate()
            .filter(|(_, n)| *n == name);
        match (matches.next(), matches.next()) {
            (Some((i, _)), None) => prepared.mesh(i).map_err(|_| invalid_model()),
            _ => Err(err_json(
                StatusCode::BAD_REQUEST,
                "Choose a unique solid from this model.",
            )),
        }
    };
    let (a, b) = (mesh(&q.a)?, mesh(&q.b)?);
    let gap = geometry::gap(&a, &b, [0.; 3]).map_err(|_| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The gap could not be measured.",
        )
    })?;
    Ok(ok_json(json!({
        "part": q.part, "a": q.a, "b": q.b,
        "gap_mm": gap.clearance_mm, "surface_distance_mm": gap.surface_distance_mm,
        "intersection_volume_mm3": gap.intersection_volume_mm3,
        "point_a": gap.point_a, "point_b": gap.point_b, "surface_only": gap.surface_only
    }))?
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Print {
    part: String,
    layer: u32,
}

fn print(project: &Project, q: Print) -> Reply {
    let (file, plate) = project
        .plate(project.part(&q.part)?)
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "This part has no linked print."))?;
    let path = file.read(plate).map_err(|_| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The sliced print could not be read.",
        )
    })?;
    let range = path.layer_moves(q.layer).ok_or_else(|| {
        err_json(
            StatusCode::BAD_REQUEST,
            "Choose an existing layer, starting at 1.",
        )
    })?;
    let seconds = path.seconds_before(range.end) - path.seconds_before(range.start);
    let mut segments = Vec::new();
    for i in range {
        let m = &path.moves[i];
        if m.extrudes() && m.width > 0 && m.height > 0 {
            add_bead(&path, i, &mut segments);
            if segments.len() > 100_000 {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "This layer is too large to preview.",
                ));
            }
        }
    }
    Ok(ok_json(json!({
        "part": q.part, "layer": q.layer, "layers": path.layers.len(),
        "z_mm": path.layers[q.layer as usize - 1].z, "seconds": seconds, "segments": segments
    }))?
    .into_response())
}

// Use the native preview's 7.5° arc steps, preserving the exact move endpoints.
fn add_bead(path: &Toolpath, i: usize, segments: &mut Vec<[f64; 4]>) {
    let [x, y, _] = if i == 0 {
        path.start
    } else {
        path.point(i - 1)
    };
    let [end_x, end_y, _] = path.point(i);
    let mut previous = (x, y);
    if let Ok(index) = path.arcs.binary_search_by_key(&(i as u32), |arc| arc.index) {
        let arc = path.arcs[index];
        let [cx, cy] = arc.centre.map(f64::from);
        let sweep = f64::from(arc.sweep);
        let n = (sweep.abs().to_degrees() / 7.5).ceil().clamp(1., 96.) as u32;
        for step in 1..n {
            let (sin, cos) = (sweep * f64::from(step) / f64::from(n)).sin_cos();
            let px = cx + (x - cx) * cos - (y - cy) * sin;
            let py = cy + (x - cx) * sin + (y - cy) * cos;
            segments.push([previous.0, previous.1, px, py]);
            previous = (px, py);
        }
    }
    if previous != (end_x, end_y) {
        segments.push([previous.0, previous.1, end_x, end_y]);
    }
}

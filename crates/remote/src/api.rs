//! Shared open-project security boundary and read-only `api.call` dispatcher.

use bomcad_render::model::Stage;
use bomcad_service::Service;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

/// Read-only `Service` operations allowed over the encrypted remote tunnel.
pub const ALLOWED_SERVICE_OPS: &[&str] = &[
    "parts.list",
    "part.details",
    "view.details",
    "view.resolve",
    "checks.list",
    "check.run",
    "print.summary",
    "fit.measure",
    "fit.choices",
    "bom",
    "build.plan",
    "cost.summary",
    "changes.list",
    "change.get",
    "guides.list",
    "versions.list",
    "compare.summary",
    "where",
    "around",
    "features",
    "gap",
    "info",
    "list",
];

/// Parameter keys that could reference arbitrary host filesystem paths — always rejected.
const FORBIDDEN_PATH_KEYS: &[&str] = &["scene", "root", "config", "out"];

/// A currently open project tracked by the Mac app.
#[derive(Clone, Debug)]
pub struct OpenProject {
    pub handle: String,
    pub root: PathBuf,
    /// Public `ProjectInfo` JSON (without local filesystem `root`).
    pub info: Value,
}

/// The active project/view currently shown on the Mac app.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActiveMacView {
    pub project: String,
    pub view: Value,
    #[serde(default)]
    pub title: Option<String>,
}

/// Shared registry of projects currently open in the Mac app.
///
/// Used by both `bomcad-remote` and `bomcad-ffi`'s agent server so every external
/// surface enforces the exact same open-project security boundary.
#[derive(Default)]
pub struct OpenProjects {
    inner: Mutex<OpenProjectsState>,
}

#[derive(Default)]
struct OpenProjectsState {
    projects: Vec<OpenProject>,
    lifetimes: std::collections::HashMap<String, Arc<()>>,
    active: Option<ActiveMacView>,
}

impl OpenProjects {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a project opened via `project.open`, using the `result` object from `Service`.
    /// Returns the updated list of public `ProjectInfo` JSON values if recorded.
    pub fn observe_open(&self, result: &Value) -> Option<Vec<Value>> {
        let handle = result.get("project")?.as_str()?.to_owned();
        let raw_root = result.get("root")?.as_str()?;
        let root = PathBuf::from(raw_root).canonicalize().unwrap_or_else(|_| PathBuf::from(raw_root));
        let info = sanitize_project_info(result);
        self.register(handle, root, info);
        Some(self.list_info())
    }

    /// Registers or updates an open project directly.
    pub fn register(&self, handle: String, root: PathBuf, info: Value) {
        let canonical = root.canonicalize().unwrap_or(root);
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !state.projects.iter().any(|p| p.handle == handle && p.root == canonical) {
            state.lifetimes.insert(handle.clone(), Arc::new(()));
        }
        if let Some(existing) = state.projects.iter_mut().find(|p| p.handle == handle) {
            existing.root = canonical;
            existing.info = info;
        } else {
            state.projects.push(OpenProject { handle, root: canonical, info });
        }
    }

    /// Removes a closed project. Returns `Some(updated_list)` if the project was tracked.
    pub fn remove(&self, handle: &str) -> Option<Vec<Value>> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = state.projects.len();
        state.lifetimes.remove(handle);
        state.projects.retain(|p| p.handle != handle);
        if state.active.as_ref().is_some_and(|a| a.project == handle) {
            state.active = None;
        }
        (state.projects.len() != before).then(|| state.projects.iter().map(|p| p.info.clone()).collect())
    }

    pub fn root_of(&self, handle: &str) -> Option<PathBuf> {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.projects.iter().find(|p| p.handle == handle).map(|p| p.root.clone())
    }

    /// Closing and reopening even the same folder ends any prior grant.
    pub(crate) fn live_project(&self, handle: &str) -> Option<(PathBuf, Weak<()>)> {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let root = state.projects.iter().find(|p| p.handle == handle)?.root.clone();
        Some((root, Arc::downgrade(state.lifetimes.get(handle)?)))
    }

    pub fn contains(&self, handle: &str) -> bool {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.projects.iter().any(|p| p.handle == handle)
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.projects.iter().map(|p| p.root.clone()).collect()
    }

    pub fn list_info(&self) -> Vec<Value> {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.projects.iter().map(|p| p.info.clone()).collect()
    }

    pub fn set_active_view(&self, active: Option<ActiveMacView>) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.active = active;
    }

    pub fn active_view(&self) -> Option<ActiveMacView> {
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.active.clone()
    }
}

/// Keeps every UI field of `ProjectInfo` while stripping the absolute host `root` path.
fn sanitize_project_info(result: &Value) -> Value {
    let mut obj = result.as_object().cloned().unwrap_or_default();
    obj.remove("root");
    Value::Object(obj)
}

/// Verifies `path` canonicalizes inside at least one of `allowed_roots`.
pub fn ensure_contained(path: &Path, allowed_roots: &[&Path]) -> std::result::Result<PathBuf, ApiError> {
    let canonical = path
        .canonicalize()
        .map_err(|_| ApiError::new("not_found", "Requested resource could not be found."))?;
    for root in allowed_roots {
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if canonical.starts_with(&canonical_root) {
            return Ok(canonical);
        }
    }
    Err(ApiError::new("forbidden", "Requested file is outside open project boundaries."))
}

#[derive(Clone, Debug)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }

    pub fn json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

pub enum ApiOutcome {
    Reply { result: Value, activity_detail: Option<String> },
    OpenOnMac { project: String, view: Value },
}

/// Executes one authenticated `api.call` request. Designed to run on a blocking thread.
pub fn dispatch(
    service: &Service,
    stage: &Arc<Stage>,
    open_projects: &OpenProjects,
    host_name: &str,
    method: &str,
    params: &Value,
) -> std::result::Result<ApiOutcome, ApiError> {
    let params_obj: Map<String, Value> = match params {
        Value::Null => Map::new(),
        Value::Object(map) => map.clone(),
        _ => return Err(ApiError::new("bad_request", "params must be a JSON object")),
    };

    match method {
        "projects.list" => {
            let projects = open_projects.list_info();
            let active = open_projects.active_view();
            Ok(ApiOutcome::Reply {
                result: json!({
                    "projects": projects,
                    "active": active,
                    "host_name": host_name,
                }),
                activity_detail: None,
            })
        }
        "mac.open" => {
            let project = params_obj
                .get("project")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::new("bad_request", "mac.open needs project"))?
                .to_owned();
            if !open_projects.contains(&project) {
                return Err(ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")));
            }
            let view = params_obj
                .get("view")
                .filter(|v| v.is_object())
                .cloned()
                .ok_or_else(|| ApiError::new("bad_request", "mac.open needs a view object"))?;
            Ok(ApiOutcome::OpenOnMac { project, view })
        }
        "render.meta" => {
            let project = params_obj
                .get("project")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::new("bad_request", "render.meta needs project"))?;
            let project_root = open_projects
                .root_of(project)
                .ok_or_else(|| ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")))?;
            let view = params_obj
                .get("view")
                .filter(|v| v.is_object())
                .ok_or_else(|| ApiError::new("bad_request", "render.meta needs a view object"))?;
            let w = params_obj.get("w").and_then(Value::as_u64).unwrap_or(1200).clamp(64, 2048) as u32;
            let h = params_obj.get("h").and_then(Value::as_u64).unwrap_or(900).clamp(64, 2048) as u32;

            let spec = service
                .resolve_stage(project, view)
                .map_err(|e| ApiError::new("not_found", format!("{e:#}")))?;
            let allowed = [project_root.as_path(), service.cache_dir()];
            if let Some(scene) = &spec.scene {
                ensure_contained(&scene.path, &allowed)?;
            }
            if let Some(print) = &spec.print {
                ensure_contained(&print.path, &allowed)?;
            }
            let (_png, beside) = bomcad_tools::picture::draw_explained(stage, service, spec, w, h)
                .map_err(|why| ApiError::new("render_failed", why))?;
            Ok(ApiOutcome::Reply {
                result: json!({ "meta": beside }),
                activity_detail: Some(format!("render.meta ({project})")),
            })
        }
        op if ALLOWED_SERVICE_OPS.contains(&op) => {
            for &key in FORBIDDEN_PATH_KEYS {
                if params_obj.contains_key(key) {
                    return Err(ApiError::new(
                        "forbidden",
                        format!("Parameter {key:?} is not permitted over Remote Access."),
                    ));
                }
            }
            let project = params_obj
                .get("project")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::new("bad_request", format!("{op} requires an open project handle")))?;
            if !open_projects.contains(project) {
                return Err(ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")));
            }
            let mut req = params_obj;
            req.insert("op".to_owned(), Value::String(op.to_owned()));
            let result = service
                .answer(&Value::Object(req))
                .map_err(|f| ApiError::new(f.code, f.message))?;
            let detail = match op {
                "parts.list" | "checks.list" | "bom" | "build.plan" | "cost.summary" | "changes.list" | "guides.list" | "versions.list" => {
                    Some(op.to_owned())
                }
                "part.details" | "change.get" | "print.summary" | "fit.measure" | "compare.summary" => {
                    let target = params.get("name").or_else(|| params.get("id")).and_then(Value::as_str);
                    Some(match target {
                        Some(t) => format!("{op}: {t}"),
                        None => op.to_owned(),
                    })
                }
                _ => None,
            };
            Ok(ApiOutcome::Reply { result, activity_detail: detail })
        }
        other => Err(ApiError::new(
            "forbidden",
            format!("Method {other:?} is not allowed over Remote Access."),
        )),
    }
}

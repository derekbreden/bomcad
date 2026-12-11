//! What a tool answers about: an open project, or one model file. How its paths are written
//! (from the project root) and how a view of it becomes a link.

use crate::{Out, Tools, failed};
use bomcad_link::Carrier;
use bomcad_mcp::ToolResult;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// A project the engine has open.
pub(crate) struct Opened {
    pub handle: String,
    /// The folder, as the engine read it: absolute, links resolved.
    pub root: PathBuf,
    pub id: String,
    /// `project.open`'s reply.
    pub summary: Value,
}

/// A model file, how to read it, and the name a link gives it.
#[derive(Clone)]
pub(crate) struct Model {
    pub path: PathBuf,
    pub units: Option<String>,
    pub up: Option<String>,
    /// A part id or a file from the root: what a `3d` link names.
    pub name: String,
    /// The project's default scene, the one a `fit/A+B` link measures in.
    pub default: bool,
}

/// What a tool answers about.
pub(crate) enum Place {
    Project(Opened),
    /// One model file, and the folder its links are made in: the nearest one above it that
    /// holds `bomcad.toml`, else its own.
    Scene { root: PathBuf, model: Model },
}

impl Place {
    pub fn root(&self) -> &Path {
        match self {
            Place::Project(opened) => &opened.root,
            Place::Scene { root, .. } => root,
        }
    }

    fn id(&self) -> Option<&str> {
        match self {
            Place::Project(opened) => Some(&opened.id),
            Place::Scene { .. } => None,
        }
    }

    /// The link to `view` (a View object) in this place.
    pub fn link(&self, view: &Value) -> Out<String> {
        link(view, self.root(), self.id())
    }

    /// `value` with every path inside the root written from the root.
    pub fn relative(&self, value: Value) -> Value {
        relative(value, self.root())
    }
}

/// The text argument `key`, when given. The server has checked its type.
pub(crate) fn text<'a>(arguments: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(Value::as_str)
}

/// The link to `view` in the project at `root`.
pub(crate) fn link(view: &Value, root: &Path, id: Option<&str>) -> Out<String> {
    let mut view = view.clone();
    view["in"] = json!(root);
    if let Some(id) = id {
        view["project"] = json!(id);
    }
    bomcad_link::format(&view, Carrier::Web).map_err(|e| {
        ToolResult::error(
            format!("that view cannot be a link: {}", e.0),
            "Fix the option it names and call again; reference with topic links lists every option and its values.",
        )
    })
}

/// `value` with every path inside `root` written from it, and `root` itself as `.`.
pub(crate) fn relative(value: Value, root: &Path) -> Value {
    let root = root.to_string_lossy();
    let prefix = format!("{root}/");
    fn walk(value: Value, root: &str, prefix: &str) -> Value {
        match value {
            Value::String(s) if s == root => json!("."),
            Value::String(s) => match s.strip_prefix(prefix) {
                Some(rest) => json!(rest),
                None => Value::String(s),
            },
            Value::Array(items) => Value::Array(items.into_iter().map(|v| walk(v, root, prefix)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, walk(v, root, prefix))).collect()),
            other => other,
        }
    }
    walk(value, &root, &prefix)
}

fn absolute(argument: &str, path: &str) -> Out<PathBuf> {
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("{argument} must be an absolute path, not {:?}", path.display().to_string()),
            "Pass the full path, such as your shell's working directory joined with it.",
        ));
    }
    Ok(path)
}

impl Tools {
    /// Opens the project folder `folder`, reading it again first when these tools opened it
    /// before and nothing else keeps it current.
    pub(crate) fn open(&self, folder: &str) -> Out<Opened> {
        let path = absolute("project", folder)?;
        self.folders.check(&path).map_err(|next| ToolResult::error(format!("bomcad cannot read {folder}."), next))?;
        if !path.is_dir() {
            return Err(ToolResult::error(
                format!("{folder} is not a folder"),
                "Pass the project folder: the one holding bomcad.toml, or the folder the model files are in.",
            ));
        }
        let request = json!({ "op": "project.open", "root": path });
        let mut summary = self.ask(request.clone())?;
        let handle = summary["project"].as_str().unwrap_or_default().to_owned();
        let root = PathBuf::from(summary["root"].as_str().unwrap_or(folder));
        let first = self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(handle.clone());
        if !first && !self.folders.watched(&root) {
            self.ask(json!({ "op": "project.refresh", "project": handle }))?;
            summary = self.ask(request)?;
        }
        let id = summary["id"].as_str().unwrap_or_default().to_owned();
        Ok(Opened { handle, root, id, summary })
    }

    /// The project (`project`) or the one model file (`scene`, read with `units` and `up`)
    /// the arguments name.
    pub(crate) fn place(&self, arguments: &Map<String, Value>) -> Out<Place> {
        match (text(arguments, "project"), text(arguments, "scene")) {
            (Some(folder), None) => Ok(Place::Project(self.open(folder)?)),
            (None, Some(file)) => self.scene(file, text(arguments, "units"), text(arguments, "up")),
            (Some(_), Some(_)) => Err(ToolResult::error(
                "pass project or scene, not both",
                "For a model inside a project, pass project with model (a part id or a file from the root).",
            )),
            (None, None) => Err(ToolResult::error(
                "this tool needs project: the project folder's absolute path",
                "Pass project, such as your shell's working directory.",
            )),
        }
    }

    fn scene(&self, file: &str, units: Option<&str>, up: Option<&str>) -> Out<Place> {
        let path = absolute("scene", file)?;
        self.folders.check(&path).map_err(|next| ToolResult::error(format!("bomcad cannot read {file}."), next))?;
        if !path.is_file() {
            return Err(ToolResult::error(
                format!("{file} is not a file"),
                "Pass a model file (.mesh .step .stp .glb .gltf .stl .3mf .obj), or pass project for a folder.",
            ));
        }
        let path = path.canonicalize().unwrap_or(path);
        let folder = path.parent().unwrap_or(Path::new("/")).to_path_buf();
        let root = folder.ancestors().find(|dir| dir.join("bomcad.toml").is_file()).unwrap_or(&folder).to_path_buf();
        let name = path.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string_lossy().into_owned());
        let model = Model { path, units: units.map(str::to_owned), up: up.map(str::to_owned), name, default: false };
        Ok(Place::Scene { root, model })
    }

    /// The model `name` draws (a part's first model, or a model file from the root), else the
    /// project's default scene.
    pub(crate) fn model(&self, opened: &Opened, name: Option<&str>) -> Out<Model> {
        let Some(name) = name else {
            return self.default_scene(opened)?.ok_or_else(|| {
                ToolResult::error(
                    format!("{} names no default scene", opened.summary["name"].as_str().unwrap_or("the project")),
                    "Pass model: a part id or a model file from the root (the parts tool lists them), or set scene in bomcad.toml.",
                )
            });
        };
        let resolved = self.ask(json!({ "op": "view.resolve", "project": opened.handle, "view": { "view": "3d", "name": name } }))?;
        let scene = &resolved["stage"]["scene"];
        Ok(Model {
            path: PathBuf::from(scene["file"].as_str().unwrap_or_default()),
            units: scene["units"].as_str().map(str::to_owned),
            up: scene["up"].as_str().map(str::to_owned),
            name: name.to_owned(),
            default: false,
        })
    }

    /// The model the project measures when none is named: `scene` in `bomcad.toml`, else the
    /// first root's model, found as a fit between any two solids finds it.
    pub(crate) fn default_scene(&self, opened: &Opened) -> Out<Option<Model>> {
        let request = json!({ "op": "view.resolve", "project": opened.handle, "view": { "view": "fit", "name": "*+*" } });
        match self.service.answer(&request) {
            Ok(resolved) => {
                let scene = &resolved["stage"]["scene"];
                let path = PathBuf::from(scene["file"].as_str().unwrap_or_default());
                let name = path.strip_prefix(&opened.root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                Ok(Some(Model {
                    path,
                    units: scene["units"].as_str().map(str::to_owned),
                    up: scene["up"].as_str().map(str::to_owned),
                    name,
                    default: true,
                }))
            }
            Err(failure) if failure.code == "not_found" => Ok(None),
            Err(failure) => Err(failed(failure)),
        }
    }
}

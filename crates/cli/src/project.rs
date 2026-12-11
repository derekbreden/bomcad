//! Which scene a command measures: `--scene`, else `BOMCAD_SCENE`, else the `scene` named in
//! the nearest `bomcad.toml` above the working directory.
use anyhow::{Context, Result, bail};
use bomcad_project::config::{self, SceneEntry};
use bomcad_scene::{Units, Up};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const PROJECT_FILE: &str = config::FILE;
pub const RULES_FILE: &str = bomcad_project::rules::FILE;

/// The project file found above a directory, or the manifest `--config` gave.
pub struct Project {
    pub config: config::Config,
    /// The project's folder: the nearest `bomcad.toml`'s, else where the search began when
    /// `--config` names the manifest.
    root: PathBuf,
    /// The manifest `--config` gave, which the project is opened with.
    given: Option<PathBuf>,
}

/// One scene to load: an absolute path and how to read it.
#[derive(Clone, Debug)]
pub struct SceneSpec {
    pub path: PathBuf,
    /// The path as replies print it: relative to the project file's directory, else to the
    /// working directory, else as it was written. Never expanded to an absolute path.
    pub shown: String,
    pub units: Option<Units>,
    pub up: Option<Up>,
}

impl SceneSpec {
    /// The fields a service request carries for this scene.
    pub fn fields(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut out = serde_json::Map::new();
        out.insert("scene".into(), self.path.to_string_lossy().into());
        if let Some(units) = self.units {
            out.insert("units".into(), units.name().into());
        }
        if let Some(up) = self.up {
            out.insert("up".into(), up_name(up).into());
        }
        out
    }
}

pub fn parse_units(text: &str) -> Result<Units> {
    Units::parse(text).with_context(|| format!("unknown unit {text:?}; use mm, cm, m, in or ft"))
}

pub fn parse_up(text: &str) -> Result<Up> {
    config::parse_up(text).with_context(|| format!("unknown up axis {text:?}; use y or z"))
}

pub use config::up_name;

impl Project {
    /// The path of the nearest `bomcad.toml` in `start` or a directory above it, unread.
    pub fn find_file(start: &Path) -> Option<PathBuf> {
        start.ancestors().map(|dir| dir.join(PROJECT_FILE)).find(|file| file.is_file())
    }

    /// The nearest `bomcad.toml` in `start` or a directory above it; with `given` (`--config`,
    /// from `start`), that manifest read for the folder of the nearest `bomcad.toml`, else
    /// `start`.
    pub fn find(start: &Path, given: Option<&Path>) -> Result<Option<Project>> {
        let found = Project::find_file(start);
        let root = |file: &Path| file.parent().unwrap_or(Path::new(".")).to_path_buf();
        let (file, root, given) = match (given, found) {
            (Some(given), found) => {
                let file = start.join(given).canonicalize().with_context(|| format!("--config {} does not exist", given.display()))?;
                let folder = found.as_deref().map_or_else(|| start.to_path_buf(), root);
                (file.clone(), folder, Some(file))
            }
            (None, Some(file)) => {
                let folder = root(&file);
                (file, folder, None)
            }
            (None, None) => return Ok(None),
        };
        let text = fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let (config, problems) = config::read(&text);
        if !problems.is_empty() {
            let lines: Vec<String> = problems
                .iter()
                .map(|p| format!("line {}: {}", p.line.map_or("?".into(), |l| l.to_string()), p.message))
                .collect();
            bail!("{} is not a valid project file: {}", file.display(), lines.join("; "));
        }
        Ok(Some(Project { config, root, given }))
    }

    pub fn dir(&self) -> &Path {
        &self.root
    }

    /// The scene an alias names, with paths taken relative to the project file.
    fn alias(&self, name: &str) -> Result<Option<SceneSpec>> {
        let Some(SceneEntry { path, units, up, .. }) = self.config.scenes.iter().find(|s| s.name == name) else {
            return Ok(None);
        };
        Ok(Some(SceneSpec {
            path: self.dir().join(path),
            shown: path.clone(),
            units: *units,
            up: *up,
        }))
    }

    pub fn aliases(&self) -> Vec<String> {
        self.config.scenes.iter().map(|s| s.name.clone()).collect()
    }
}

/// Resolve a scene named by alias or path. A path is taken relative to `base`.
pub fn named(project: Option<&Project>, value: &str, base: &Path) -> Result<SceneSpec> {
    if let Some(spec) = project.map(|p| p.alias(value)).transpose()?.flatten() {
        return Ok(spec);
    }
    let path = base.join(value);
    if !path.exists() {
        match project {
            Some(project) => return found(project, value),
            None => bail!("scene {value:?} is not a file (looked for {})", path.display()),
        }
    }
    Ok(SceneSpec {
        path,
        shown: value.to_owned(),
        units: None,
        up: None,
    })
}

/// The model a name finds in the project by the lookup every name goes through (a part's id, a
/// path, a scene, a part's name or alias, a path without its extension, a file name): a part's
/// first model, or a model file.
fn found(project: &Project, value: &str) -> Result<SceneSpec> {
    let options = bomcad_project::Options { config: project.given.clone() };
    let read = bomcad_project::Project::open(project.dir(), &options).map_err(|e| anyhow::anyhow!(e))?;
    let model = match read.find(value) {
        bomcad_project::Found::Part(part) => match part.models.first() {
            Some(model) => model.clone(),
            None => bail!("scene {value:?} is part {}, which has no model", part.id),
        },
        bomcad_project::Found::File(path) if bomcad_project::walk::model_ext(&path).is_some() => read.model_file(&path),
        bomcad_project::Found::File(path) => bail!("scene {value:?} is {path}, which is not a model file"),
        bomcad_project::Found::Ambiguous(ambiguity) => bail!("scene {}; name one of them as it is listed", ambiguity.message(value)),
        bomcad_project::Found::Nothing => {
            let near = read.nearest(value);
            let near = if near.is_empty() { String::new() } else { format!(" (nearest: {})", near.join(", ")) };
            let known = project.aliases();
            let scenes = if known.is_empty() { String::new() } else { format!("; its scenes are {}", known.join(", ")) };
            bail!("scene {value:?} is neither a file nor a name in the project{near}{scenes}")
        }
    };
    Ok(SceneSpec { path: read.path(&model.read), shown: model.file.clone(), units: model.units, up: model.up })
}

/// The scene a command measures. `explicit` is `--scene`; `start` is where the project file
/// search begins and what relative paths are taken against.
pub fn resolve(
    explicit: Option<&str>,
    start: &Path,
    units: Option<&str>,
    up: Option<&str>,
    config: Option<&Path>,
) -> Result<SceneSpec> {
    let project = Project::find(start, config)?;
    let env = std::env::var("BOMCAD_SCENE")
        .ok()
        .filter(|v| !v.is_empty());
    let mut spec = if let Some(value) = explicit.or(env.as_deref()) {
        named(project.as_ref(), value, start)?
    } else if let Some((project, value)) = project
        .as_ref()
        .and_then(|p| p.config.scene.as_deref().map(|v| (p, v)))
    {
        named(Some(project), value, project.dir())?
    } else {
        bail!(
            "no scene: pass --scene <alias|path>, set BOMCAD_SCENE, or write scene = \"...\" in a bomcad.toml"
        )
    };
    apply(&mut spec, units, up, project.as_ref(), start)?;
    Ok(spec)
}

/// `--units` and `--up` override what the project file says.
pub fn apply(
    spec: &mut SceneSpec,
    units: Option<&str>,
    up: Option<&str>,
    project: Option<&Project>,
    start: &Path,
) -> Result<()> {
    if let Some(units) = units {
        spec.units = Some(parse_units(units)?);
    }
    if let Some(up) = up {
        spec.up = Some(parse_up(up)?);
    }
    spec.path = absolute(&spec.path)?;
    spec.shown = shown(&spec.path, project, start, &spec.shown);
    Ok(())
}

/// `path` relative to the project file's directory when it lies there, else relative to
/// `start` when it lies there, else `typed` as written.
pub fn shown(path: &Path, project: Option<&Project>, start: &Path, typed: &str) -> String {
    let bases = project
        .map(|p| p.dir().to_path_buf())
        .into_iter()
        .chain([start.to_path_buf()]);
    for base in bases {
        if let Ok(base) = base.canonicalize() {
            if let Ok(rest) = path.strip_prefix(&base) {
                return rest.to_string_lossy().into_owned();
            }
        }
    }
    typed.to_owned()
}

fn absolute(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("scene not found: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bomcad-project-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub/deeper")).unwrap();
        dir
    }

    #[test]
    fn the_project_file_names_scenes_relative_to_itself() -> Result<()> {
        let dir = temp("aliases");
        fs::write(dir.join("a.mesh"), b"x")?;
        fs::write(dir.join("sub/b.glb"), b"x")?;
        fs::write(
            dir.join(PROJECT_FILE),
            "scene = \"main\"\n[scenes]\nmain = \"a.mesh\"\n[scenes.other]\npath = \"sub/b.glb\"\nunits = \"m\"\nup = \"y\"\n",
        )?;
        let start = dir.join("sub/deeper");
        let spec = resolve(None, &start, None, None, None)?;
        assert!(spec.path.ends_with("a.mesh"));
        assert!(spec.units.is_none());
        let other = resolve(Some("other"), &start, None, None, None)?;
        assert!(other.path.ends_with("sub/b.glb"));
        assert_eq!(other.units, Some(Units::Metre));
        assert_eq!(other.up, Some(Up::Y));
        let overridden = resolve(Some("other"), &start, Some("mm"), Some("z"), None)?;
        assert_eq!(overridden.units, Some(Units::Millimetre));
        assert_eq!(overridden.up, Some(Up::Z));
        assert_eq!(spec.shown, "a.mesh");
        let by_path = resolve(Some("../b.glb"), &start, None, None, None)?;
        assert!(by_path.path.ends_with("sub/b.glb"));
        assert_eq!(by_path.shown, "sub/b.glb");
        let outside = resolve(Some("../../../outside.mesh"), &start, None, None, None);
        assert!(outside.is_err());
        let e = resolve(Some("nothing"), &start, None, None, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("main, other"), "{e}");
        assert!(resolve(Some("main"), &start, Some("furlong"), None, None).is_err());
        fs::write(dir.join(PROJECT_FILE), "scene = \"main\"\nsurprise = 1\n")?;
        assert!(resolve(None, &start, None, None, None).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn a_scene_name_is_looked_up_in_the_manifest_config_gives() -> Result<()> {
        let dir = temp("given");
        fs::write(dir.join("a.mesh"), b"x")?;
        fs::write(dir.join("sub/b.glb"), b"x")?;
        fs::write(dir.join(PROJECT_FILE), "scene = \"main\"\n[scenes]\nmain = \"a.mesh\"\n")?;
        fs::write(dir.join("other.toml"), "[parts]\nfile = \"alt.json\"\n")?;
        fs::write(dir.join("alt.json"), r#"{"schema": 1, "parts": [{"id": "W-1", "name": "Widget", "kind": "made", "models": [{"file": "sub/b.glb"}]}]}"#)?;
        let start = dir.join("sub/deeper");
        let e = resolve(Some("Widget"), &start, None, None, None).unwrap_err().to_string();
        assert!(e.contains("neither a file nor a name in the project"), "{e}");
        let given = resolve(Some("Widget"), &start, None, None, Some(Path::new("../../other.toml")))?;
        assert!(given.path.ends_with("sub/b.glb"), "{}", given.path.display());
        assert_eq!(given.shown, "sub/b.glb");
        let by_id = resolve(Some("w-1"), &dir, None, None, Some(Path::new("other.toml")))?;
        assert!(by_id.path.ends_with("sub/b.glb"));
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

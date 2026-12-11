//! Which scene a command measures: `--scene`, else `BOMCAD_SCENE`, else the `scene` named in
//! the nearest `bomcad.toml` above the working directory.
use anyhow::{Context, Result, bail};
use bomcad_scene::{Units, Up};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const PROJECT_FILE: &str = "bomcad.toml";
pub const RULES_FILE: &str = "bomcad.rules.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    scene: Option<String>,
    #[serde(default)]
    scenes: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Path(String),
    Full(Full),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Full {
    path: String,
    units: Option<String>,
    up: Option<String>,
}

/// The project file found above a directory.
pub struct Project {
    pub file: PathBuf,
    default: Option<String>,
    scenes: BTreeMap<String, Entry>,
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
    match text
        .trim()
        .trim_start_matches('+')
        .to_ascii_lowercase()
        .as_str()
    {
        "y" => Ok(Up::Y),
        "z" => Ok(Up::Z),
        _ => bail!("unknown up axis {text:?}; use y or z"),
    }
}

pub fn up_name(up: Up) -> &'static str {
    match up {
        Up::Y => "y",
        Up::Z => "z",
    }
}

impl Project {
    /// The nearest `bomcad.toml` in `start` or a directory above it.
    pub fn find(start: &Path) -> Result<Option<Project>> {
        for dir in start.ancestors() {
            let file = dir.join(PROJECT_FILE);
            if file.is_file() {
                let text = fs::read_to_string(&file)
                    .with_context(|| format!("reading {}", file.display()))?;
                let parsed: ProjectFile = toml::from_str(&text)
                    .with_context(|| format!("{} is not a valid project file", file.display()))?;
                return Ok(Some(Project {
                    file,
                    default: parsed.scene,
                    scenes: parsed.scenes,
                }));
            }
        }
        Ok(None)
    }

    pub fn dir(&self) -> &Path {
        self.file.parent().unwrap_or(Path::new("."))
    }

    /// The scene an alias names, with paths taken relative to the project file.
    fn alias(&self, name: &str) -> Result<Option<SceneSpec>> {
        let Some(entry) = self.scenes.get(name) else {
            return Ok(None);
        };
        let (path, units, up) = match entry {
            Entry::Path(path) => (path, None, None),
            Entry::Full(full) => (&full.path, full.units.as_deref(), full.up.as_deref()),
        };
        let units = units
            .map(parse_units)
            .transpose()
            .with_context(|| format!("scene {name:?} in {}", self.file.display()))?;
        let up = up
            .map(parse_up)
            .transpose()
            .with_context(|| format!("scene {name:?} in {}", self.file.display()))?;
        Ok(Some(SceneSpec {
            path: self.dir().join(path),
            shown: path.clone(),
            units,
            up,
        }))
    }

    pub fn aliases(&self) -> Vec<String> {
        self.scenes.keys().cloned().collect()
    }
}

/// Resolve a scene named by alias or path. A path is taken relative to `base`.
pub fn named(project: Option<&Project>, value: &str, base: &Path) -> Result<SceneSpec> {
    if let Some(spec) = project.map(|p| p.alias(value)).transpose()?.flatten() {
        return Ok(spec);
    }
    let path = base.join(value);
    if !path.exists() {
        let known = project.map(Project::aliases).unwrap_or_default();
        if known.is_empty() {
            bail!(
                "scene {value:?} is not a file (looked for {})",
                path.display()
            );
        }
        bail!(
            "scene {value:?} is neither a file nor a scene alias ({})",
            known.join(", ")
        );
    }
    Ok(SceneSpec {
        path,
        shown: value.to_owned(),
        units: None,
        up: None,
    })
}

/// The scene a command measures. `explicit` is `--scene`; `start` is where the project file
/// search begins and what relative paths are taken against.
pub fn resolve(
    explicit: Option<&str>,
    start: &Path,
    units: Option<&str>,
    up: Option<&str>,
) -> Result<SceneSpec> {
    let project = Project::find(start)?;
    let env = std::env::var("BOMCAD_SCENE")
        .ok()
        .filter(|v| !v.is_empty());
    let mut spec = if let Some(value) = explicit.or(env.as_deref()) {
        named(project.as_ref(), value, start)?
    } else if let Some((project, value)) = project
        .as_ref()
        .and_then(|p| p.default.as_deref().map(|v| (p, v)))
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
        let spec = resolve(None, &start, None, None)?;
        assert!(spec.path.ends_with("a.mesh"));
        assert!(spec.units.is_none());
        let other = resolve(Some("other"), &start, None, None)?;
        assert!(other.path.ends_with("sub/b.glb"));
        assert_eq!(other.units, Some(Units::Metre));
        assert_eq!(other.up, Some(Up::Y));
        let overridden = resolve(Some("other"), &start, Some("mm"), Some("z"))?;
        assert_eq!(overridden.units, Some(Units::Millimetre));
        assert_eq!(overridden.up, Some(Up::Z));
        assert_eq!(spec.shown, "a.mesh");
        let by_path = resolve(Some("../b.glb"), &start, None, None)?;
        assert!(by_path.path.ends_with("sub/b.glb"));
        assert_eq!(by_path.shown, "sub/b.glb");
        let outside = resolve(Some("../../../outside.mesh"), &start, None, None);
        assert!(outside.is_err());
        let e = resolve(Some("nothing"), &start, None, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("main, other"), "{e}");
        assert!(resolve(Some("main"), &start, Some("furlong"), None).is_err());
        fs::write(dir.join(PROJECT_FILE), "scene = \"main\"\nsurprise = 1\n")?;
        assert!(resolve(None, &start, None, None).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

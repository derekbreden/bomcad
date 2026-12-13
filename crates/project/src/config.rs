//! `bomcad.toml`: every key PROJECT.md names, and nothing else.
use crate::{Problem, toml_lines};
use bomcad_scene::{Units, Up};
use toml::{Table, Value};

pub const FILE: &str = "bomcad.toml";

/// A short name for a model file, with how to read it.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneEntry {
    pub name: String,
    pub path: String,
    pub units: Option<Units>,
    pub up: Option<Up>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub units: Option<Units>,
    pub up: Option<Up>,
}

/// How a fit is meant to go together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FitKind {
    Fixed,
    Sliding,
    Press,
    #[default]
    Clear,
}

impl FitKind {
    pub fn name(self) -> &'static str {
        match self {
            FitKind::Fixed => "fixed",
            FitKind::Sliding => "sliding",
            FitKind::Press => "press",
            FitKind::Clear => "clear",
        }
    }

    /// The clearance this kind means when a fit states no `gap`, least and most in mm. `clear`
    /// has no most.
    pub fn range(self) -> [f64; 2] {
        match self {
            FitKind::Fixed => [0.05, 0.30],
            FitKind::Sliding => [0.15, 0.50],
            FitKind::Press => [-0.20, -0.01],
            FitKind::Clear => [0.5, f64::INFINITY],
        }
    }
}

/// One `[[fit]]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub id: String,
    pub name: Option<String>,
    /// Solid globs, or one part id.
    pub a: Vec<String>,
    pub b: Vec<String>,
    pub scene: Option<String>,
    pub kind: FitKind,
    pub gap: Option<[f64; 2]>,
    pub pull: Option<[f64; 3]>,
    pub travel: Option<f64>,
    pub note: Option<String>,
    pub line: Option<u32>,
}

impl Fit {
    /// The clearance meant: `gap`, else what `kind` means.
    pub fn meant(&self) -> [f64; 2] {
        self.gap.unwrap_or(self.kind.range())
    }
}

/// What `bomcad.toml` says. A section that could not be read is `None`, so nothing stands in for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub name: Option<String>,
    pub id: Option<String>,
    pub viewer: Option<String>,
    pub scene: Option<String>,
    pub scenes: Vec<SceneEntry>,
    pub files: Option<Files>,
    /// `[parts] file` and `base`.
    pub parts_file: Option<Option<String>>,
    pub parts_base: Option<String>,
    pub prints_file: Option<Option<String>>,
    pub guides_include: Option<Option<Vec<String>>>,
    pub changes_dir: Option<String>,
    pub rules_file: Option<String>,
    pub fits: Vec<Fit>,
    /// `[costs]`; `None` when the section could not be read.
    pub costs: Option<Costs>,
    /// `[stock] file`: `Some(None)` for the default.
    pub stock_file: Option<Option<String>>,
}

/// `[costs]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Costs {
    /// An ISO 4217 code, upper case.
    pub currency: Option<String>,
    /// What an hour of work costs, in `currency`.
    pub labor_rate: Option<f64>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            name: None,
            id: None,
            viewer: None,
            scene: None,
            scenes: Vec::new(),
            files: Some(Files::default()),
            parts_file: Some(None),
            parts_base: Some(".".into()),
            prints_file: Some(None),
            guides_include: Some(None),
            changes_dir: Some("changes".into()),
            rules_file: Some(crate::rules::FILE.into()),
            fits: Vec::new(),
            costs: Some(Costs::default()),
            stock_file: Some(None),
        }
    }
}

impl Config {
    /// What a manifest that could not be read at all says: nothing, so no part of the project
    /// that it governs is read.
    pub fn failed() -> Config {
        Config {
            files: None,
            parts_file: None,
            parts_base: None,
            prints_file: None,
            guides_include: None,
            changes_dir: None,
            rules_file: None,
            costs: None,
            stock_file: None,
            ..Config::default()
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    problems: Vec<Problem>,
}

const TOP: [&str; 15] = ["name", "id", "viewer", "scene", "scenes", "files", "parts", "prints", "guides", "changes", "rules", "costs", "stock", "fit", "$"];

impl Reader<'_> {
    fn problem(&mut self, table: &str, entry: usize, key: Option<&str>, message: String) {
        let line = toml_lines::line_of(self.text, &toml_lines::Place { table, entry, key });
        let key = match (table, key) {
            ("", Some(k)) => Some(k.to_owned()),
            ("", None) => None,
            (t, Some(k)) => Some(format!("{t}.{k}")),
            (t, None) => Some(t.to_owned()),
        };
        self.problems.push(Problem { file: FILE.into(), line, key, message });
    }

    /// The keys of `table` that `known` does not name, each reported.
    fn unknown(&mut self, table: &Table, at: &str, entry: usize, known: &[&str]) -> bool {
        let mut clean = true;
        for key in table.keys() {
            if !known.contains(&key.as_str()) {
                let message = format!("unknown key {key:?}; {} takes {}", if at.is_empty() { "bomcad.toml".to_owned() } else { format!("[{at}]") }, known.join(", "));
                self.problem(at, entry, Some(key), message);
                clean = false;
            }
        }
        clean
    }

    fn text(&mut self, table: &Table, at: &str, entry: usize, key: &str) -> Result<Option<String>, ()> {
        match table.get(key) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
            Some(Value::String(_)) => {
                self.problem(at, entry, Some(key), format!("{key} is empty"));
                Err(())
            }
            Some(other) => {
                self.problem(at, entry, Some(key), format!("{key} must be text, not {}", other.type_str()));
                Err(())
            }
        }
    }

    fn texts(&mut self, table: &Table, at: &str, entry: usize, key: &str) -> Result<Option<Vec<String>>, ()> {
        match table.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) if items.iter().all(|i| i.as_str().is_some_and(|s| !s.is_empty())) => {
                Ok(Some(items.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect()))
            }
            Some(_) => {
                self.problem(at, entry, Some(key), format!("{key} must be a list of text, such as [\"cad/**\"]"));
                Err(())
            }
        }
    }

    fn numbers<const N: usize>(&mut self, table: &Table, at: &str, entry: usize, key: &str) -> Result<Option<[f64; N]>, ()> {
        let Some(value) = table.get(key) else { return Ok(None) };
        let numbers: Option<Vec<f64>> = value.as_array().and_then(|a| a.iter().map(number).collect());
        match numbers.and_then(|n| <[f64; N]>::try_from(n).ok()) {
            Some(v) => Ok(Some(v)),
            None => {
                self.problem(at, entry, Some(key), format!("{key} must be a list of {N} numbers"));
                Err(())
            }
        }
    }

    fn units(&mut self, table: &Table, at: &str, entry: usize) -> Result<Option<Units>, ()> {
        let Some(text) = self.text(table, at, entry, "units")? else { return Ok(None) };
        match Units::parse(&text) {
            Some(units) => Ok(Some(units)),
            None => {
                self.problem(at, entry, Some("units"), format!("unknown unit {text:?}; use mm, cm, m, in or ft"));
                Err(())
            }
        }
    }

    fn up(&mut self, table: &Table, at: &str, entry: usize) -> Result<Option<Up>, ()> {
        let Some(text) = self.text(table, at, entry, "up")? else { return Ok(None) };
        match parse_up(&text) {
            Some(up) => Ok(Some(up)),
            None => {
                self.problem(at, entry, Some("up"), format!("unknown up axis {text:?}; use y or z"));
                Err(())
            }
        }
    }

    /// A section that must be a table, or `None` when it is absent.
    fn section<'t>(&mut self, top: &'t Table, key: &str) -> Result<Option<&'t Table>, ()> {
        match top.get(key) {
            None => Ok(None),
            Some(Value::Table(t)) => Ok(Some(t)),
            Some(other) => {
                self.problem("", 0, Some(key), format!("{key} must be a table ([{key}]), not {}", other.type_str()));
                Err(())
            }
        }
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

pub fn parse_up(text: &str) -> Option<Up> {
    match text.trim().trim_start_matches('+').to_ascii_lowercase().as_str() {
        "y" => Some(Up::Y),
        "z" => Some(Up::Z),
        _ => None,
    }
}

pub fn up_name(up: Up) -> &'static str {
    match up {
        Up::Y => "y",
        Up::Z => "z",
    }
}

fn check_globs(reader: &mut Reader, globs: &[String], at: &str, key: &str) -> Result<(), ()> {
    for glob in globs {
        if let Err(e) = globset::Glob::new(glob) {
            reader.problem(at, 0, Some(key), format!("{glob:?} is not a glob: {}", e.kind()));
            return Err(());
        }
    }
    Ok(())
}

/// Reads `bomcad.toml`. Every problem is returned; a section with a problem is `None`.
pub fn read(text: &str) -> (Config, Vec<Problem>) {
    let mut reader = Reader { text, problems: Vec::new() };
    let top: Table = match text.parse() {
        Ok(t) => t,
        Err(e) => {
            let e: toml::de::Error = e;
            let line = e.span().map(|s| toml_lines::line_at(text, s.start));
            let problem = Problem { file: FILE.into(), line, key: None, message: format!("not TOML: {}", e.message()) };
            return (Config::failed(), vec![problem]);
        }
    };
    let mut config = Config::default();
    reader.unknown(&top, "", 0, &TOP[..TOP.len() - 1]);
    config.name = reader.text(&top, "", 0, "name").unwrap_or(None);
    config.id = reader.text(&top, "", 0, "id").unwrap_or(None);
    if let Some(id) = &config.id {
        if !crate::valid_id(id) {
            reader.problem("", 0, Some("id"), format!("id {id:?} must be letters, digits, -, _ and ."));
            config.id = None;
        }
    }
    config.viewer = reader.text(&top, "", 0, "viewer").unwrap_or(None);
    config.scene = reader.text(&top, "", 0, "scene").unwrap_or(None);

    if let Ok(Some(scenes)) = reader.section(&top, "scenes") {
        for (name, entry) in scenes {
            match entry {
                Value::String(path) => config.scenes.push(SceneEntry { name: name.clone(), path: path.clone(), units: None, up: None }),
                Value::Table(t) => {
                    let at = format!("scenes.{name}");
                    let known = reader.unknown(t, &at, 0, &["path", "units", "up"]);
                    let path = reader.text(t, &at, 0, "path");
                    let units = reader.units(t, &at, 0);
                    let up = reader.up(t, &at, 0);
                    match (known, path, units, up) {
                        (true, Ok(Some(path)), Ok(units), Ok(up)) => config.scenes.push(SceneEntry { name: name.clone(), path, units, up }),
                        (_, Ok(None), _, _) => reader.problem("scenes", 0, Some(name), format!("scene {name:?} needs a path")),
                        _ => (),
                    }
                }
                other => reader.problem("scenes", 0, Some(name), format!("scene {name:?} must be a path or {{ path, units, up }}, not {}", other.type_str())),
            }
        }
    }

    config.files = match reader.section(&top, "files") {
        Err(()) => None,
        Ok(None) => Some(Files::default()),
        Ok(Some(t)) => (|| {
            let known = reader.unknown(t, "files", 0, &["include", "exclude", "units", "up"]);
            let include = reader.texts(t, "files", 0, "include")?.unwrap_or_default();
            let exclude = reader.texts(t, "files", 0, "exclude")?.unwrap_or_default();
            check_globs(&mut reader, &include, "files", "include")?;
            check_globs(&mut reader, &exclude, "files", "exclude")?;
            let units = reader.units(t, "files", 0)?;
            let up = reader.up(t, "files", 0)?;
            known.then_some(Files { include, exclude, units, up }).ok_or(())
        })()
        .ok(),
    };

    match reader.section(&top, "parts") {
        Err(()) => (config.parts_file, config.parts_base) = (None, None),
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "parts", 0, &["file", "base"]);
            let file = reader.text(t, "parts", 0, "file");
            let base = reader.text(t, "parts", 0, "base");
            (config.parts_file, config.parts_base) = match (known, file, base) {
                (true, Ok(file), Ok(base)) => (Some(file), Some(base.unwrap_or_else(|| ".".into()))),
                _ => (None, None),
            };
        }
    }

    match reader.section(&top, "prints") {
        Err(()) => config.prints_file = None,
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "prints", 0, &["file"]);
            config.prints_file = reader.text(t, "prints", 0, "file").ok().filter(|_| known);
        }
    }

    match reader.section(&top, "guides") {
        Err(()) => config.guides_include = None,
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "guides", 0, &["include"]);
            let include = reader.texts(t, "guides", 0, "include");
            let checked = match &include {
                Ok(Some(globs)) => check_globs(&mut reader, globs, "guides", "include"),
                _ => Ok(()),
            };
            config.guides_include = include.ok().filter(|_| known && checked.is_ok());
        }
    }

    match reader.section(&top, "changes") {
        Err(()) => config.changes_dir = None,
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "changes", 0, &["dir"]);
            config.changes_dir = reader.text(t, "changes", 0, "dir").ok().filter(|_| known).map(|d| d.unwrap_or_else(|| "changes".into()));
        }
    }

    match reader.section(&top, "rules") {
        Err(()) => config.rules_file = None,
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "rules", 0, &["file"]);
            config.rules_file = reader.text(t, "rules", 0, "file").ok().filter(|_| known).map(|f| f.unwrap_or_else(|| crate::rules::FILE.into()));
        }
    }

    config.costs = match reader.section(&top, "costs") {
        Err(()) => None,
        Ok(None) => Some(Costs::default()),
        Ok(Some(t)) => (|| {
            let known = reader.unknown(t, "costs", 0, &["currency", "labor_rate"]);
            let currency = match reader.text(t, "costs", 0, "currency")? {
                Some(code) if code.len() == 3 && code.bytes().all(|b| b.is_ascii_alphabetic()) => Some(code.to_ascii_uppercase()),
                Some(code) => {
                    reader.problem("costs", 0, Some("currency"), format!("currency {code:?} must be a three-letter ISO 4217 code, such as \"USD\" or \"EUR\""));
                    return Err(());
                }
                None => None,
            };
            let labor_rate = match t.get("labor_rate") {
                None => None,
                Some(v) => match number(v) {
                    Some(n) if n >= 0.0 => Some(n),
                    _ => {
                        reader.problem("costs", 0, Some("labor_rate"), "labor_rate must be a number, 0 or more: what an hour of work costs".into());
                        return Err(());
                    }
                },
            };
            known.then_some(Costs { currency, labor_rate }).ok_or(())
        })()
        .ok(),
    };

    match reader.section(&top, "stock") {
        Err(()) => config.stock_file = None,
        Ok(None) => (),
        Ok(Some(t)) => {
            let known = reader.unknown(t, "stock", 0, &["file"]);
            config.stock_file = reader.text(t, "stock", 0, "file").ok().filter(|_| known);
        }
    }

    match top.get("fit") {
        None => (),
        Some(Value::Array(entries)) => {
            for (entry, value) in entries.iter().enumerate() {
                let Value::Table(t) = value else {
                    reader.problem("", 0, Some("fit"), "each fit is a [[fit]] table".into());
                    continue;
                };
                if let Some(fit) = read_fit(&mut reader, t, entry) {
                    if config.fits.iter().any(|f| f.id == fit.id) {
                        reader.problem("fit", entry, Some("id"), format!("fit id {:?} is used twice", fit.id));
                    } else {
                        config.fits.push(fit);
                    }
                }
            }
        }
        Some(_) => reader.problem("", 0, Some("fit"), "fits are written as [[fit]] tables".into()),
    }
    (config, reader.problems)
}

fn sides(reader: &mut Reader, t: &Table, entry: usize, key: &str) -> Result<Vec<String>, ()> {
    match t.get(key) {
        None => {
            reader.problem("fit", entry, None, format!("a fit needs {key}: solid globs or a part id"));
            Err(())
        }
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.split(',').map(str::trim).filter(|g| !g.is_empty()).map(str::to_owned).collect()),
        Some(Value::Array(items)) if !items.is_empty() && items.iter().all(|i| i.as_str().is_some_and(|s| !s.is_empty())) => {
            Ok(items.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect())
        }
        Some(_) => {
            reader.problem("fit", entry, Some(key), format!("{key} must be solid globs or a part id, as text or a list of text"));
            Err(())
        }
    }
}

fn read_fit(reader: &mut Reader, t: &Table, entry: usize) -> Option<Fit> {
    let known = reader.unknown(t, "fit", entry, &["id", "name", "a", "b", "scene", "kind", "gap", "pull", "travel", "note"]);
    let line = toml_lines::line_of(reader.text, &toml_lines::Place { table: "fit", entry, key: None });
    let id = match reader.text(t, "fit", entry, "id") {
        Ok(Some(id)) if !id.contains(['/', '+', ' ']) => Some(id),
        Ok(Some(id)) => {
            reader.problem("fit", entry, Some("id"), format!("fit id {id:?} cannot hold /, + or a space"));
            None
        }
        Ok(None) => {
            reader.problem("fit", entry, None, "a fit needs an id".into());
            None
        }
        Err(()) => None,
    };
    let name = reader.text(t, "fit", entry, "name");
    let a = sides(reader, t, entry, "a");
    let b = sides(reader, t, entry, "b");
    let scene = reader.text(t, "fit", entry, "scene");
    let note = reader.text(t, "fit", entry, "note");
    let kind = match reader.text(t, "fit", entry, "kind") {
        Ok(None) => Ok(FitKind::Clear),
        Ok(Some(k)) => match k.as_str() {
            "fixed" => Ok(FitKind::Fixed),
            "sliding" => Ok(FitKind::Sliding),
            "press" => Ok(FitKind::Press),
            "clear" => Ok(FitKind::Clear),
            _ => {
                reader.problem("fit", entry, Some("kind"), format!("kind {k:?} must be fixed, sliding, press or clear"));
                Err(())
            }
        },
        Err(()) => Err(()),
    };
    let gap = reader.numbers::<2>(t, "fit", entry, "gap").and_then(|g| match g {
        Some([lo, hi]) if lo > hi => {
            reader.problem("fit", entry, Some("gap"), format!("gap [{lo}, {hi}] has its least above its most"));
            Err(())
        }
        g => Ok(g),
    });
    let pull = reader.numbers::<3>(t, "fit", entry, "pull").and_then(|p| match p {
        Some(v) if v.iter().all(|c| *c == 0.0) => {
            reader.problem("fit", entry, Some("pull"), "pull [0, 0, 0] points nowhere".into());
            Err(())
        }
        p => Ok(p),
    });
    let travel = match t.get("travel") {
        None => Ok(None),
        Some(v) => match number(v) {
            Some(n) if n > 0.0 => Ok(Some(n)),
            _ => {
                reader.problem("fit", entry, Some("travel"), "travel must be a length above 0, in mm".into());
                Err(())
            }
        },
    };
    if !known {
        return None;
    }
    Some(Fit {
        id: id?,
        name: name.ok()?,
        a: a.ok()?,
        b: b.ok()?,
        scene: scene.ok()?,
        kind: kind.ok()?,
        gap: gap.ok()?,
        pull: pull.ok()?,
        travel: travel.ok()?,
        note: note.ok()?,
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_reads() {
        let text = r#"
name = "Bench Valve Module"
id = "bench-valve"
viewer = "https://example.org/viewer"
scene = "assembly"

[scenes]
assembly = "cad/assembly.glb"
manifold = { path = "cad/manifold.stl", units = "in", up = "y" }

[files]
include = ["cad/**", "prints/**"]
exclude = ["**/archive/**"]
units = "cm"
up = "z"

[parts]
file = "ledger/parts.json"
base = "ledger"

[prints]
file = "prints.json"

[guides]
include = ["docs/**/*.pdf"]

[changes]
dir = "history"

[rules]
file = "checks.toml"

[costs]
currency = "eur"
labor_rate = 42.5

[stock]
file = "ledger/stock.json"

[[fit]]
id = "spool-in-bore"
name = "Spool in the bore"
a = "valve-spool"
b = ["manifold-*", "plug"]
scene = "cad/assembly.glb"
kind = "sliding"
gap = [0.15, 0.35]
pull = [0, 0, 1]
travel = 12.5
note = "Honed bore"

[[fit]]
id = "press"
a = "pin"
b = "hub"
kind = "press"
"#;
        let (config, problems) = read(text);
        assert_eq!(problems, vec![]);
        assert_eq!(config.name.as_deref(), Some("Bench Valve Module"));
        assert_eq!(config.id.as_deref(), Some("bench-valve"));
        assert_eq!(config.viewer.as_deref(), Some("https://example.org/viewer"));
        assert_eq!(config.scene.as_deref(), Some("assembly"));
        assert_eq!(config.scenes[0], SceneEntry { name: "assembly".into(), path: "cad/assembly.glb".into(), units: None, up: None });
        assert_eq!(config.scenes[1], SceneEntry { name: "manifold".into(), path: "cad/manifold.stl".into(), units: Some(Units::Inch), up: Some(Up::Y) });
        let files = config.files.unwrap();
        assert_eq!(files.include, ["cad/**", "prints/**"]);
        assert_eq!(files.exclude, ["**/archive/**"]);
        assert_eq!((files.units, files.up), (Some(Units::Centimetre), Some(Up::Z)));
        assert_eq!(config.parts_file, Some(Some("ledger/parts.json".into())));
        assert_eq!(config.parts_base.as_deref(), Some("ledger"));
        assert_eq!(config.prints_file, Some(Some("prints.json".into())));
        assert_eq!(config.guides_include, Some(Some(vec!["docs/**/*.pdf".to_owned()])));
        assert_eq!(config.changes_dir.as_deref(), Some("history"));
        assert_eq!(config.rules_file.as_deref(), Some("checks.toml"));
        assert_eq!(config.costs, Some(Costs { currency: Some("EUR".into()), labor_rate: Some(42.5) }));
        assert_eq!(config.stock_file, Some(Some("ledger/stock.json".into())));
        let fit = &config.fits[0];
        assert_eq!(fit.id, "spool-in-bore");
        assert_eq!(fit.a, ["valve-spool"]);
        assert_eq!(fit.b, ["manifold-*", "plug"]);
        assert_eq!((fit.kind, fit.gap, fit.pull, fit.travel), (FitKind::Sliding, Some([0.15, 0.35]), Some([0.0, 0.0, 1.0]), Some(12.5)));
        assert_eq!(fit.meant(), [0.15, 0.35]);
        assert_eq!(fit.line, Some(40));
        assert_eq!(config.fits[1].meant(), [-0.20, -0.01]);
        assert_eq!(config.fits[1].line, Some(52));
    }

    #[test]
    fn an_empty_file_takes_every_default() {
        let (config, problems) = read("");
        assert!(problems.is_empty());
        assert_eq!(config, Config::default());
        assert_eq!(config.rules_file.as_deref(), Some("bomcad.rules.toml"));
        assert_eq!(config.changes_dir.as_deref(), Some("changes"));
    }

    #[test]
    fn each_problem_names_its_line_and_key() {
        let one = |text: &str| {
            let (config, problems) = read(text);
            assert_eq!(problems.len(), 1, "{problems:?}");
            (config, problems.into_iter().next().unwrap())
        };
        let (_, p) = one("name = \"x\"\nsurprise = 1\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("surprise")));
        assert!(p.message.starts_with("unknown key \"surprise\""), "{}", p.message);

        let (config, p) = one("[parts]\nfile = \"p.json\"\nbsae = \"x\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(3), Some("parts.bsae")));
        assert_eq!(config.parts_file, None, "a [parts] that failed is not read at all");

        let (config, p) = one("[files]\nunits = \"furlong\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("files.units")));
        assert_eq!(config.files, None);

        let (_, p) = one("[[fit]]\nid = \"a\"\na = \"x\"\nb = \"y\"\n\n[[fit]]\nid = \"b\"\na = \"x\"\nb = \"y\"\nkind = \"snug\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(10), Some("fit.kind")));

        let (config, p) = one("[[fit]]\nid = \"a\"\nb = \"y\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(1), Some("fit")));
        assert!(config.fits.is_empty());

        let (_, p) = one("[[fit]]\nid = \"a\"\na = \"x\"\nb = \"y\"\n[[fit]]\nid = \"a\"\na = \"x\"\nb = \"y\"\n");
        assert_eq!((p.line, p.message.as_str()), (Some(6), "fit id \"a\" is used twice"));

        let (_, p) = one("name = 3\n");
        assert_eq!((p.line, p.message.as_str()), (Some(1), "name must be text, not integer"));

        let (_, p) = one("[[fit]]\nid = \"a\"\na = \"x\"\nb = \"y\"\ngap = [0.3, 0.1]\n");
        assert_eq!(p.line, Some(5));

        let (_, p) = one("[scenes]\nm = { path = \"m.stl\", up = \"x\" }\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("scenes.m.up")));

        let (config, p) = one("[costs]\ncurrency = \"dollars\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("costs.currency")));
        assert_eq!(config.costs, None);

        let (config, p) = one("[costs]\nlabor_rate = -5\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("costs.labor_rate")));
        assert_eq!(config.costs, None);

        let (config, p) = one("[stock]\npath = \"s.json\"\n");
        assert_eq!((p.line, p.key.as_deref()), (Some(2), Some("stock.path")));
        assert_eq!(config.stock_file, None);

        let (config, p) = one("name = \"x\"\n[parts\nfile = 1\n");
        assert_eq!(p.line, Some(2));
        assert!(p.message.starts_with("not TOML"), "{}", p.message);
        assert_eq!((config.files, config.parts_file, config.rules_file), (None, None, None));
        assert_eq!((config.costs, config.stock_file), (None, None));
    }
}

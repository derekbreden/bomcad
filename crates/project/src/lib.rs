//! A project folder: discovery, manifest, catalog, prints, fits, rules, changes and guides.
//!
//! [`PROJECT.md`](../PROJECT.md) says what is read. [`Project::open`] never stops at the first
//! problem: it reads everything it can, keeps every problem with its file, line and key, and
//! never puts a default in place of a file that failed.
pub mod catalog;
pub mod changes;
pub mod config;
mod imports;
pub mod json;
pub mod names;
pub mod rules;
pub mod stock;
mod toml_lines;
pub mod walk;
mod watch;

use bomcad_scene::{Units, Up};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
pub use changes::Change;
pub use config::{Config, Costs, Fit, FitKind};
pub use stock::{Stock, StockEntry};
pub use names::{Ambiguity, Names, Rule};
pub use walk::{Index, Stamp};
pub use watch::Watch;

/// Something in a project that could not be read as written.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    /// The file, from the project root.
    pub file: String,
    pub line: Option<u32>,
    pub key: Option<String>,
    pub message: String,
}

/// What a part is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Assembly,
    Made,
    Bought,
    Tool,
    /// A file found by discovery, or one no catalog part names.
    File,
    /// A catalog part whose kind is missing or is none of the four.
    Other,
}

impl Kind {
    /// A catalog's kind, in any accepted spelling.
    pub fn read(text: &str) -> Option<Kind> {
        Some(match text {
            "assembly" => Kind::Assembly,
            "made" | "manufactured" => Kind::Made,
            "bought" | "purchased" => Kind::Bought,
            "tool" | "tooling" | "equipment" => Kind::Tool,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Assembly => "assembly",
            Kind::Made => "made",
            Kind::Bought => "bought",
            Kind::Tool => "tool",
            Kind::File => "file",
            Kind::Other => "other",
        }
    }

    /// The sidebar section of this kind.
    pub fn section(self) -> &'static str {
        match self {
            Kind::Assembly => "Assemblies",
            Kind::Made => "Made",
            Kind::Bought => "Bought",
            Kind::Tool => "Tools",
            Kind::File => "Other files",
            Kind::Other => "Other kinds",
        }
    }
}

/// A named set of solids, offered as one switch.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub solids: Vec<String>,
}

/// A file that draws a part.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// The file named, from the root.
    pub file: String,
    /// The file read for its triangles: `X.step.mesh` for `X.step` when it is there, else `file`.
    pub read: String,
    /// Which solids of the file are the part, as globs; empty for all.
    pub solids: Vec<String>,
    pub groups: Vec<Group>,
    pub units: Option<Units>,
    pub up: Option<Up>,
    pub more: Map<String, Value>,
}

/// Where a part's print was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintSource {
    Catalog,
    Prints,
    Discovery,
}

impl PrintSource {
    pub fn name(self) -> &'static str {
        match self {
            PrintSource::Catalog => "catalog",
            PrintSource::Prints => "prints",
            PrintSource::Discovery => "discovery",
        }
    }
}

/// A sliced file and its plate.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintRef {
    /// From the root. An entry that names a file without a folder is the sliced file of that
    /// name discovery found, the newest when several are; the name alone when none is.
    pub file: String,
    pub plate: u32,
    pub title: Option<String>,
    pub from: PrintSource,
    pub more: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub title: String,
    pub file: String,
    pub more: Map<String, Value>,
}

/// One line of a bill of materials.
#[derive(Clone, Debug, PartialEq)]
pub struct BomItem {
    pub part: String,
    pub quantity: f64,
    pub unit: String,
    pub solids: Vec<String>,
    pub note: Option<String>,
    pub more: Map<String, Value>,
    pub line: Option<u32>,
}

/// One place a part is bought.
#[derive(Clone, Debug, PartialEq)]
pub struct Buy {
    pub from: Option<String>,
    /// The seller's number for it.
    pub number: Option<String>,
    pub url: Option<String>,
    /// What one pack costs, in the project's currency.
    pub price: Option<f64>,
    /// How many of the part's unit one pack holds.
    pub pack: f64,
    pub lead_days: Option<f64>,
    /// When the price was last seen.
    pub checked: Option<String>,
    pub note: Option<String>,
    pub more: Map<String, Value>,
}

/// A part: from the catalog, or a model or sliced file found by discovery.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: Kind,
    pub aliases: Vec<String>,
    pub models: Vec<Model>,
    pub prints: Vec<PrintRef>,
    pub documents: Vec<Document>,
    pub bom: Vec<BomItem>,
    /// Keys of an object-form `bom` besides `items`.
    pub bom_more: Map<String, Value>,
    pub maker_number: Option<String>,
    /// What it is counted in: `ea` unless the catalog says otherwise.
    pub unit: String,
    /// Where it is bought, preferred seller first.
    pub buy: Vec<Buy>,
    /// Hands-on minutes to make or put together one, not counting what its `bom` lists.
    pub labor_minutes: Option<f64>,
    /// Extension fields retained for project tools.
    pub more: Map<String, Value>,
    /// Its line in the catalog.
    pub line: Option<u32>,
    /// For a file found by discovery, the folder it sits in.
    pub folder: Option<String>,
    /// A model or sliced file no catalog part names.
    pub other: bool,
}

/// A PDF guide or drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Guide {
    pub file: String,
    pub title: String,
    pub summary: Option<String>,
    pub parts: Vec<String>,
    pub stamp: Option<Stamp>,
    /// Facts in `X.pdf.json` bomcad does not name.
    pub more: Map<String, Value>,
}

/// The rules file and what it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub file: String,
    pub scene: Option<String>,
    pub rules: Vec<rules::Rule>,
}

/// How to open a project.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Read the manifest from this file instead of the folder's `bomcad.toml`.
    pub config: Option<PathBuf>,
}

/// An open project folder.
#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    pub id: String,
    pub name: String,
    pub config: Config,
    /// The manifest read, from the root, when there was one.
    pub config_file: Option<String>,
    /// The catalog read, from the root, when there was one.
    pub catalog_file: Option<String>,
    pub catalog_stamp: Option<Stamp>,
    pub cost_root: Option<String>,
    pub parts: Vec<Part>,
    /// The stock file read, when there is one in the layout PROJECT.md names.
    pub stock: Option<Stock>,
    /// Ids of the parts listed first.
    pub roots: Vec<String>,
    pub fits: Vec<Fit>,
    pub rules: Option<Rules>,
    pub rules_stamp: Option<Stamp>,
    pub prints_stamp: Option<Stamp>,
    pub changes: Vec<Change>,
    pub guides: Vec<Guide>,
    pub index: Index,
    pub problems: Vec<Problem>,
    pub took: Duration,
    /// What this reading depended on, to tell whether the folder changed since.
    pub watch: Watch,
    /// What [`Project::find`] reads, built from this reading.
    pub names: Names,
}

/// What a name in a link finds.
#[derive(Clone, Debug, PartialEq)]
pub enum Found<'a> {
    Part(&'a Part),
    /// A file of the project no part names, from the root.
    File(String),
    /// A name the first rule that matched it matched more than one thing by.
    Ambiguous(Ambiguity),
    Nothing,
}

/// Letters, digits, `-`, `_` and `.`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// `path` taken from `base`, both from the root, with `.` and `..` worked out; `None` when it
/// leaves the root or is absolute.
pub fn join(base: &str, path: &str) -> Option<String> {
    if path.starts_with('/') || path.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for piece in base.split('/').chain(path.split('/')) {
        match piece {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `*` matches any run of characters and `?` one character, ignoring case, over a whole name.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => n.first().is_some_and(|m| m.to_lowercase().eq(c.to_lowercase())) && go(rest, &n[1..]),
        }
    }
    go(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

fn folder_name(root: &Path) -> String {
    root.file_name().and_then(|n| n.to_str()).unwrap_or("project").to_owned()
}

/// The id a folder's name gives: lower-cased, anything but letters, digits, `-`, `_` and `.` as `-`.
pub fn id_of(name: &str) -> String {
    let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    if id.is_empty() { "project".into() } else { id }
}

impl Project {
    /// Opens `root`. Fails only when `root` is not a readable folder; everything else that
    /// cannot be read is a problem in [`Project::problems`].
    pub fn open(root: &Path, options: &Options) -> Result<Project, String> {
        let started = Instant::now();
        let began = watch::now();
        let root = root.canonicalize().map_err(|e| format!("{}: {e}", root.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a folder", root.display()));
        }
        let mut problems = Vec::new();
        let config_path = options.config.clone().unwrap_or_else(|| root.join(config::FILE));
        let (config, config_file) = if config_path.is_file() {
            let shown = shown(&root, &config_path);
            match std::fs::read_to_string(&config_path) {
                Ok(text) => {
                    let (config, found) = config::read(&text);
                    problems.extend(found.into_iter().map(|p| Problem { file: shown.clone(), ..p }));
                    (config, Some(shown))
                }
                Err(e) => {
                    problems.push(Problem { file: shown.clone(), line: None, key: None, message: format!("cannot read: {e}") });
                    (Config::failed(), Some(shown))
                }
            }
        } else {
            if options.config.is_some() {
                return Err(format!("{} does not exist", config_path.display()));
            }
            (Config::default(), None)
        };
        let name = config.name.clone().unwrap_or_else(|| folder_name(&root));
        let id = config.id.clone().unwrap_or_else(|| id_of(&folder_name(&root)));
        let index = match &config.files {
            Some(files) => walk::walk(&root, files),
            None => Index::default(),
        };
        let mut project = Project {
            root,
            id,
            name,
            config,
            config_file,
            catalog_file: None,
            catalog_stamp: None,
            cost_root: None,
            parts: Vec::new(),
            stock: None,
            roots: Vec::new(),
            fits: Vec::new(),
            rules: None,
            rules_stamp: None,
            prints_stamp: None,
            changes: Vec::new(),
            guides: Vec::new(),
            index,
            problems,
            took: Duration::ZERO,
            watch: Watch::default(),
            names: Names::default(),
        };
        project.read_parts();
        project.read_stock();
        project.read_prints();
        project.fits = project.config.fits.clone();
        project.check_fits();
        project.read_rules();
        if let Some(dir) = project.config.changes_dir.clone() {
            let (changes, found) = changes::read_all(&project.root, &dir);
            project.changes = changes;
            project.problems.extend(found);
        }
        project.read_guides();
        project.check_gltf_units();
        project.names = Names::of(&project);
        project.watch = Watch::of(&project, &config_path, began);
        project.took = started.elapsed();
        Ok(project)
    }

    /// The files and folders that changed since this reading, from the root; `None` when the
    /// folder is as it was read. Takes a stamp of each, and lists no folder.
    pub fn stale(&self) -> Option<Vec<String>> {
        self.watch.changed(&self.root)
    }

    fn file_named(&self, path: &str) -> bool {
        self.index.models.contains_key(path) || self.root.join(path).is_file()
    }

    /// How a model file is read: its `.mesh` beside it, and the units and up axis `[scenes]`
    /// or `[files]` give it.
    fn model(&self, file: &str, solids: Vec<String>, groups: Vec<Group>, more: Map<String, Value>) -> Model {
        let companion = format!("{file}.mesh");
        let read = if walk::model_ext(file).is_some_and(|(ext, _)| ext != "mesh") && self.file_named(&companion) { companion } else { file.to_owned() };
        let scene = self.config.scenes.iter().find(|s| join("", &s.path).as_deref() == Some(file));
        let files = self.config.files.as_ref();
        Model {
            file: file.to_owned(),
            read,
            solids,
            groups,
            units: scene.and_then(|s| s.units).or(files.and_then(|f| f.units)),
            up: scene.and_then(|s| s.up).or(files.and_then(|f| f.up)),
            more,
        }
    }

    /// How any model file of the project is read, whether or not a part names it.
    pub fn model_file(&self, file: &str) -> Model {
        self.model(file, Vec::new(), Vec::new(), Map::new())
    }

    /// Model files grouped by folder and stem, the one shown first.
    fn discovered(&self) -> Vec<(String, String, Vec<String>)> {
        let mut groups: BTreeMap<(String, String), Vec<(u8, String)>> = BTreeMap::new();
        for path in self.index.models.keys() {
            if walk::companion_of(path).is_some_and(|base| self.index.models.contains_key(base)) {
                continue;
            }
            let rank = if walk::companion_of(path).is_some() { 0 } else { walk::model_ext(path).map_or(9, |(_, r)| r) };
            let key = (walk::folder(path).to_owned(), walk::stem(path).to_owned());
            groups.entry(key).or_default().push((rank, path.clone()));
        }
        groups
            .into_iter()
            .map(|((folder, stem), mut files)| {
                files.sort();
                (folder, stem, files.into_iter().map(|(_, f)| f).collect())
            })
            .collect()
    }

    fn read_parts(&mut self) {
        let catalog_path = match &self.config.parts_file {
            None => return,
            Some(Some(file)) => match join("", file) {
                Some(path) => Some((path, true)),
                None => {
                    self.problems.push(Problem {
                        file: self.config_file.clone().unwrap_or_default(),
                        line: None,
                        key: Some("parts.file".into()),
                        message: format!("{file:?} is not a path inside the project"),
                    });
                    return;
                }
            },
            Some(None) => self.root.join("parts.json").is_file().then(|| ("parts.json".to_owned(), false)),
        };
        let Some((file, named)) = catalog_path else {
            self.parts = self
                .discovered()
                .into_iter()
                .map(|(folder, stem, files)| {
                    let id = if folder.is_empty() { stem.clone() } else { format!("{folder}/{stem}") };
                    let models = files.iter().map(|f| self.model(f, Vec::new(), Vec::new(), Map::new())).collect();
                    self.discovered_part(id, stem, folder, models, Vec::new())
                })
                .collect();
            if let Some(scene) = self.default_scene() {
                if let Some(part) = self.parts.iter().find(|p| p.models.iter().any(|m| m.file == scene || m.read == scene)) {
                    self.roots = vec![part.id.clone()];
                }
            }
            return;
        };
        let full = self.root.join(&file);
        let text = match std::fs::read_to_string(&full) {
            Ok(text) => text,
            Err(e) => {
                let message = if named && !full.exists() { "the catalog named by [parts] file does not exist".to_owned() } else { format!("cannot read: {e}") };
                self.problems.push(Problem { file: file.clone(), line: None, key: None, message });
                return;
            }
        };
        self.catalog_file = Some(file.clone());
        self.catalog_stamp = Stamp::of(&full);
        let base = self.config.parts_base.clone().unwrap_or_else(|| ".".into());
        let (catalog, found) = catalog::read(&text, &file, &base);
        self.problems.extend(found);
        let Some(mut catalog) = catalog else { return };
        self.cost_root = catalog.cost_root.clone();
        self.problems.extend(imports::expand(&self.root, &base, &file, &mut catalog.parts));
        self.problems.extend(catalog::units(&mut catalog, &file));
        self.problems.extend(catalog::integrity(&catalog, &file));
        let named: BTreeSet<String> = catalog.parts.iter().flat_map(|p| p.models.iter().map(|m| m.file.clone())).collect();
        self.roots = match &catalog.roots {
            Some(roots) => roots.iter().map(|(id, _)| id.clone()).filter(|id| catalog.parts.iter().any(|p| p.id == *id)).collect(),
            None => {
                let contained: BTreeSet<&str> = catalog.parts.iter().flat_map(|p| p.bom.iter().map(|i| i.part.as_str())).collect();
                catalog.parts.iter().filter(|p| !contained.contains(p.id.as_str())).map(|p| p.id.clone()).collect()
            }
        };
        self.parts = catalog
            .parts
            .into_iter()
            .map(|mut part| {
                part.models = part.models.into_iter().map(|m| self.model(&m.file, m.solids, m.groups, m.more)).collect();
                part
            })
            .collect();
        let others: Vec<Part> = self
            .discovered()
            .into_iter()
            .flat_map(|(folder, _, files)| files.into_iter().map(move |f| (folder.clone(), f)))
            .filter(|(_, file)| !named.contains(file) && !walk::companion_of(file).is_some_and(|b| named.contains(b)))
            .map(|(folder, file)| {
                let model = self.model(&file, Vec::new(), Vec::new(), Map::new());
                let mut part = self.discovered_part(file.clone(), walk::stem(&file).to_owned(), folder, vec![model], Vec::new());
                part.other = true;
                part
            })
            .collect();
        self.parts.extend(others);
    }

    fn discovered_part(&self, id: String, name: String, folder: String, models: Vec<Model>, prints: Vec<PrintRef>) -> Part {
        Part {
            id,
            name,
            description: None,
            kind: Kind::File,
            aliases: Vec::new(),
            models,
            prints,
            documents: Vec::new(),
            bom: Vec::new(),
            bom_more: Map::new(),
            maker_number: None,
            unit: "ea".into(),
            buy: Vec::new(),
            labor_minutes: None,
            more: Map::new(),
            line: None,
            folder: Some(folder),
            other: false,
        }
    }

    /// The sliced file a name without a folder stands for: the file at `base` when it is there,
    /// else the newest sliced file of that name discovery found.
    fn sliced_named(&self, base: &str, name: &str) -> Option<String> {
        if let Some(path) = join(base, name).filter(|p| self.index.sliced.contains_key(p) || self.root.join(p).is_file()) {
            return Some(path);
        }
        self.index
            .sliced
            .iter()
            .filter(|(path, _)| path.rsplit('/').next() == Some(name))
            .max_by(|(a, x), (b, y)| x.modified.total_cmp(&y.modified).then_with(|| b.cmp(a)))
            .map(|(path, _)| path.clone())
    }

    /// Finds each catalog print named without a folder among the sliced files.
    fn find_bare_prints(&mut self) {
        let base = self.config.parts_base.clone().unwrap_or_else(|| ".".into());
        let file = self.catalog_file.clone().unwrap_or_default();
        let mut problems = Vec::new();
        for index in 0..self.parts.len() {
            for at in 0..self.parts[index].prints.len() {
                let name = self.parts[index].prints[at].file.clone();
                if name.contains('/') {
                    continue;
                }
                match self.sliced_named(&base, &name) {
                    Some(path) => self.parts[index].prints[at].file = path,
                    None => problems.push(Problem {
                        file: file.clone(),
                        line: self.parts[index].line,
                        key: Some("prints".into()),
                        message: format!("part {}: no sliced file named {name:?} was found; give its path from {}", self.parts[index].id, if base == "." { "the root".to_owned() } else { base.clone() }),
                    }),
                }
            }
        }
        self.problems.extend(problems);
    }

    fn read_prints(&mut self) {
        self.find_bare_prints();
        match self.config.prints_file.clone() {
            None => return,
            Some(Some(file)) => self.read_prints_file(&file),
            Some(None) => {
                if self.root.join("prints.json").is_file() {
                    self.read_prints_file("prints.json");
                }
            }
        }
        let mut newest: BTreeMap<usize, (f64, String)> = BTreeMap::new();
        let mut alone = Vec::new();
        let named: BTreeSet<&str> = self.parts.iter().flat_map(|p| p.prints.iter().map(|r| r.file.as_str())).collect();
        for (path, stamp) in self.index.sliced.iter().filter(|(path, _)| !named.contains(path.as_str())) {
            let stem = walk::stem(path);
            let folder = walk::folder(path);
            let owner = self
                .parts
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let model = p.models.first()?;
                    let model_folder = walk::folder(&model.file);
                    let inside = model_folder.is_empty() || folder == model_folder || folder.starts_with(&format!("{model_folder}/"));
                    (walk::stem(&model.file) == stem && inside).then_some((model_folder.len(), i))
                })
                .max();
            match owner {
                Some((_, i)) => {
                    if newest.get(&i).is_none_or(|(t, _)| stamp.modified > *t) {
                        newest.insert(i, (stamp.modified, path.clone()));
                    }
                }
                None => alone.push(path.clone()),
            }
        }
        for (i, (_, file)) in newest {
            if self.parts[i].prints.is_empty() {
                self.parts[i].prints.push(PrintRef { file, plate: 1, title: None, from: PrintSource::Discovery, more: Map::new() });
            }
        }
        for file in alone {
            let print = PrintRef { file: file.clone(), plate: 1, title: None, from: PrintSource::Discovery, more: Map::new() };
            let mut part = self.discovered_part(file.clone(), walk::stem(&file).to_owned(), walk::folder(&file).to_owned(), Vec::new(), vec![print]);
            part.other = self.catalog_file.is_some();
            self.parts.push(part);
        }
    }

    fn read_prints_file(&mut self, file: &str) {
        let Some(path) = join("", file) else {
            self.problems.push(Problem { file: self.config_file.clone().unwrap_or_default(), line: None, key: Some("prints.file".into()), message: format!("{file:?} is not a path inside the project") });
            return;
        };
        let full = self.root.join(&path);
        let text = match std::fs::read_to_string(&full) {
            Ok(text) => text,
            Err(e) => {
                let message = if !full.exists() { "the prints file named by [prints] file does not exist".to_owned() } else { format!("cannot read: {e}") };
                self.problems.push(Problem { file: path, line: None, key: None, message });
                return;
            }
        };
        self.prints_stamp = Stamp::of(&full);
        let problem = |line: u32, key: &str, message: String| Problem { file: path.clone(), line: Some(line), key: Some(key.into()), message };
        let top = match json::parse(&text) {
            Ok(top) => top,
            Err(e) => {
                self.problems.push(Problem { file: path.clone(), line: Some(e.line), key: None, message: format!("not JSON: {}", e.message) });
                return;
            }
        };
        let Some(entries) = top.as_object() else {
            self.problems.push(problem(top.line, "", "a prints file is an object keyed by part id".into()));
            return;
        };
        for (id, entry) in entries {
            let Some(index) = self.parts.iter().position(|p| p.id == *id) else {
                self.problems.push(problem(entry.line, id, format!("{id:?} is not a part")));
                continue;
            };
            // A print catalog can carry a single-plate preview next to it for a
            // sliced archive that isn't checked into the project.
            let recording = || {
                let hash = entry.get("sha256")?.as_str()?;
                if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                let file = join(walk::folder(&path), &format!("{hash}.json.gz"))?;
                let local = self.path(&file).canonicalize().ok()?;
                (local.is_file() && local.starts_with(self.root.canonicalize().ok()?)).then_some(file)
            };
            let file = match (entry.get("file"), entry.get("slice")) {
                (Some(f), None) | (None, Some(f)) => match f.as_str() {
                    Some(name) if !name.is_empty() && !name.contains('/') => match self.sliced_named("", name).or_else(recording) {
                        Some(found) => Some(found),
                        None => {
                            self.problems.push(problem(entry.line, id, format!("the print of {id}: no sliced file named {name:?} was found; give its path from the root")));
                            continue;
                        }
                    },
                    other => other.and_then(|f| join("", f)).map(|file| {
                        if self.path(&file).is_file() { file } else { recording().unwrap_or(file) }
                    }),
                },
                (Some(_), Some(_)) => {
                    self.problems.push(problem(entry.line, id, format!("the print of {id} gives file and slice together; give one")));
                    continue;
                }
                (None, None) => None,
            };
            let Some(file) = file else {
                self.problems.push(problem(entry.line, id, format!("the print of {id} needs a file inside the project")));
                continue;
            };
            let plate = match entry.get("plate").map(|p| p.as_f64()) {
                None => 1,
                Some(Some(n)) if n >= 1.0 && n.fract() == 0.0 => n as u32,
                Some(_) => {
                    self.problems.push(problem(entry.line, id, format!("the plate of {id}'s print must be a whole number from 1")));
                    continue;
                }
            };
            let title = entry.get("title").and_then(|t| t.as_str()).map(str::to_owned);
            let mut more: Map<String, Value> = entry.as_object().unwrap_or_default().iter().filter(|(k, _)| !["file", "slice", "plate", "title"].contains(&k.as_str())).map(|(k, v)| (k.clone(), v.to_value())).collect();
            if file.ends_with(".json.gz") && let Some(slice) = entry.get("slice").or_else(|| entry.get("file")) {
                more.insert("slice".into(), slice.to_value());
            }
            if self.parts[index].prints.is_empty() {
                self.parts[index].prints.push(PrintRef { file, plate, title, from: PrintSource::Prints, more });
            }
        }
    }

    fn check_fits(&mut self) {
        let file = self.config_file.clone().unwrap_or_default();
        let ids: BTreeSet<&str> = self.parts.iter().map(|p| p.id.as_str()).collect();
        let mut problems = Vec::new();
        for fit in &self.fits {
            if let Some(scene) = &fit.scene {
                if self.scene_path(scene).is_none() {
                    problems.push(Problem { file: file.clone(), line: fit.line, key: Some("fit.scene".into()), message: format!("fit {}: scene {scene:?} is neither a [scenes] name nor a file", fit.id) });
                }
            }
            for side in [&fit.a, &fit.b] {
                if side.len() == 1 && !side[0].contains(['*', '?']) && !ids.contains(side[0].as_str()) && ids.iter().any(|id| id.eq_ignore_ascii_case(&side[0])) {
                    problems.push(Problem { file: file.clone(), line: fit.line, key: Some("fit".into()), message: format!("fit {}: {:?} differs from a part id only in case", fit.id, side[0]) });
                }
            }
        }
        self.problems.extend(problems);
    }

    fn read_rules(&mut self) {
        let Some(file) = self.config.rules_file.clone() else { return };
        let Some(path) = join("", &file) else {
            self.problems.push(Problem { file: self.config_file.clone().unwrap_or_default(), line: None, key: Some("rules.file".into()), message: format!("{file:?} is not a path inside the project") });
            return;
        };
        let full = self.root.join(&path);
        if !full.is_file() {
            if path != rules::FILE {
                self.problems.push(Problem { file: path, line: None, key: None, message: "the rules file named by [rules] file does not exist".into() });
            }
            return;
        }
        self.rules_stamp = Stamp::of(&full);
        match std::fs::read_to_string(&full) {
            Ok(text) => {
                let (read, found) = rules::read(&text, &path);
                self.problems.extend(found);
                self.rules = read.map(|r| Rules { file: path, scene: r.scene, rules: r.rules });
            }
            Err(e) => self.problems.push(Problem { file: path, line: None, key: None, message: format!("cannot read: {e}") }),
        }
    }

    fn read_guides(&mut self) {
        let Some(include) = self.config.guides_include.clone() else { return };
        let matcher = include.as_ref().and_then(|globs| {
            let mut builder = globset::GlobSetBuilder::new();
            for g in globs {
                builder.add(globset::GlobBuilder::new(g).literal_separator(true).build().ok()?);
            }
            builder.build().ok()
        });
        let mut files: BTreeMap<String, Option<String>> = BTreeMap::new();
        for path in self.index.pdfs.keys() {
            if matcher.as_ref().is_none_or(|m| m.is_match(path)) {
                files.insert(path.clone(), None);
            }
        }
        for part in &self.parts {
            for doc in &part.documents {
                if doc.file.to_ascii_lowercase().ends_with(".pdf") && self.root.join(&doc.file).is_file() {
                    files.entry(doc.file.clone()).or_insert_with(|| Some(doc.title.clone()));
                }
            }
        }
        for (file, title) in files {
            let mut guide = Guide {
                title: title.unwrap_or_else(|| walk::stem(&file).to_owned()),
                summary: None,
                parts: self.parts.iter().filter(|p| p.documents.iter().any(|d| d.file == file)).map(|p| p.id.clone()).collect(),
                stamp: Stamp::of(&self.root.join(&file)),
                file: file.clone(),
                more: Map::new(),
            };
            let facts = format!("{file}.json");
            if self.root.join(&facts).is_file() {
                match std::fs::read_to_string(self.root.join(&facts)).map_err(|e| (None, e.to_string())).and_then(|t| json::parse(&t).map_err(|e| (Some(e.line), e.message))) {
                    Ok(node) => {
                        guide.more = node.as_object().unwrap_or_default().iter().filter(|(k, _)| !["title", "summary", "parts"].contains(&k.as_str())).map(|(k, v)| (k.clone(), v.to_value())).collect();
                        if let Some(title) = node.get("title").and_then(|t| t.as_str()) {
                            guide.title = title.to_owned();
                        }
                        guide.summary = node.get("summary").and_then(|t| t.as_str()).map(str::to_owned);
                        for id in node.get("parts").and_then(|p| p.as_array()).unwrap_or_default() {
                            match id.as_str() {
                                Some(id) if self.parts.iter().any(|p| p.id == id) => {
                                    if !guide.parts.iter().any(|p| p == id) {
                                        guide.parts.push(id.to_owned());
                                    }
                                }
                                _ => self.problems.push(Problem { file: facts.clone(), line: Some(id.line), key: Some("parts".into()), message: format!("{} is not a part", id.to_value()) }),
                            }
                        }
                    }
                    Err((line, message)) => self.problems.push(Problem { file: facts.clone(), line, key: None, message: format!("not JSON: {message}") }),
                }
            }
            self.guides.push(guide);
        }
    }

    /// A glTF whose units the project does not state and whose contents, read as glTF's
    /// metres, are longer than [`GLTF_METRES`] is a problem: it was most likely written in
    /// millimetres. Only the file's JSON is read.
    fn check_gltf_units(&mut self) {
        let mut seen = BTreeSet::new();
        let mut problems = Vec::new();
        for model in self.parts.iter().flat_map(|p| &p.models) {
            if model.units.is_some() || !seen.insert(model.read.clone()) {
                continue;
            }
            let Ok(Some(extent)) = bomcad_io::unstated_gltf_extent(&self.root.join(&model.read)) else { continue };
            if extent > GLTF_METRES {
                problems.push(Problem {
                    file: model.read.clone(),
                    line: None,
                    key: Some("units".into()),
                    message: format!(
                        "this glTF states no unit, so it reads in metres: {} m long. If it was written in millimetres, say so in bomcad.toml: units = \"mm\" under [files], or on its [scenes] entry",
                        short_number(extent)
                    ),
                });
            }
        }
        self.problems.extend(problems);
    }

    /// The path, from the root, of a `[scenes]` name or a model path.
    pub fn scene_path(&self, name: &str) -> Option<String> {
        if let Some(scene) = self.config.scenes.iter().find(|s| s.name == name) {
            return join("", &scene.path);
        }
        join("", name).filter(|p| self.file_named(p))
    }

    /// The scene commands and fits use when none is named: `scene` in `bomcad.toml`, else the
    /// first root's model.
    pub fn default_scene(&self) -> Option<String> {
        if let Some(scene) = &self.config.scene {
            return self.scene_path(scene);
        }
        self.roots.iter().filter_map(|id| self.part(id)).find_map(|p| p.models.first()).map(|m| m.file.clone())
    }

    pub fn part(&self, id: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// What a name finds, by the rules of [`names`]: a part's id, a file path, a `[scenes]`
    /// name, a part's name or alias, a model's path without its extension, a model's file name.
    pub fn find(&self, name: &str) -> Found<'_> {
        self.names.find(self, name).0
    }

    /// What a name finds, and the rule that found it.
    pub fn lookup(&self, name: &str) -> (Found<'_>, Option<Rule>) {
        self.names.find(self, name)
    }

    /// Up to five names of the project near `name`, best first, for a refusal's hint.
    pub fn nearest(&self, name: &str) -> Vec<String> {
        self.names.nearest(self, name)
    }

    /// The parts whose bom names `id`.
    pub fn used_in(&self, id: &str) -> Vec<&Part> {
        self.parts.iter().filter(|p| p.bom.iter().any(|i| i.part == id)).collect()
    }

    /// The places the project has anything for, in the order the app shows them.
    pub fn places(&self) -> Vec<&'static str> {
        let mut places = Vec::new();
        if !self.parts.is_empty() {
            places.push("parts");
        }
        if self.parts.iter().any(|part| !part.bom.is_empty()) {
            places.push("build");
        }
        let prints = self.parts.iter().any(|p| !p.prints.is_empty() && !p.models.is_empty());
        if self.rules.as_ref().is_some_and(|r| !r.rules.is_empty()) || !self.fits.is_empty() || self.catalog_file.is_some() || prints {
            places.push("checks");
        }
        if !self.changes.is_empty() {
            places.push("changes");
        }
        if !self.guides.is_empty() {
            places.push("guides");
        }
        places
    }

    /// The files costs and stock are read from: the stock file, and a ledger kept beside the
    /// catalog.
    fn ledger_paths(&self) -> impl Iterator<Item = String> + '_ {
        let folder = self.catalog_file.as_deref().and_then(|file| Path::new(file).parent());
        ["bom.md", "labor.md", "stock.json", "purchases.export.json", "purchases.md"]
            .into_iter()
            .filter_map(move |name| Some(folder?.join(name).to_string_lossy().into_owned()))
            .chain(self.stock_path())
    }

    /// The stock file `[stock] file` names, else `stock.json` at the root.
    fn stock_path(&self) -> Option<String> {
        match self.config.stock_file.as_ref()? {
            Some(file) => join("", file),
            None => Some(stock::FILE.to_owned()),
        }
    }

    fn read_stock(&mut self) {
        let Some(named) = self.config.stock_file.clone() else { return };
        let Some(path) = self.stock_path() else {
            self.problems.push(Problem {
                file: self.config_file.clone().unwrap_or_default(),
                line: None,
                key: Some("stock.file".into()),
                message: format!("{:?} is not a path inside the project", named.unwrap_or_default()),
            });
            return;
        };
        let full = self.root.join(&path);
        if !full.is_file() {
            if named.is_some() {
                self.problems.push(Problem { file: path, line: None, key: None, message: "the stock file named by [stock] file does not exist".into() });
            }
            return;
        }
        match std::fs::read_to_string(&full) {
            Ok(text) => {
                let beside = self.catalog_file.as_deref().map(|c| join(walk::folder(c), stock::FILE).unwrap_or_default());
                let (stock, found) = stock::read(&text, &path, &self.parts, beside.as_deref() == Some(path.as_str()));
                self.problems.extend(found);
                self.stock = stock;
            }
            Err(e) => self.problems.push(Problem { file: path, line: None, key: None, message: format!("cannot read: {e}") }),
        }
    }

    /// The absolute path of a file from the root.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

/// The longest a glTF that states no unit may be, in metres, before it is reported as most
/// likely written in other units.
pub const GLTF_METRES: f64 = 10.0;

/// A length for a message: whole numbers without decimals, others to three places.
fn short_number(v: f64) -> String {
    if (v - v.round()).abs() < 5e-4 { format!("{:.0}", v.round()) } else { format!("{v:.3}").trim_end_matches('0').trim_end_matches('.').to_owned() }
}

/// A path as problems name it: from the root when inside it, else as given.
fn shown(root: &Path, path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    path.strip_prefix(root).map_or_else(|_| path.to_string_lossy().into_owned(), |p| p.to_string_lossy().into_owned())
}

/// What changed between two readings of one project.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Changed {
    pub kind: &'static str,
    pub names: Vec<String>,
}

/// What differs from `before` to `after`. `paths` (from the root) are files the caller knows
/// changed, so a model rewritten within the clock's grain is still reported.
pub fn changed(before: &Project, after: &Project, paths: &[String]) -> Vec<Changed> {
    let mut out: Vec<Changed> = Vec::new();
    let mut add = |kind: &'static str, names: Vec<String>| {
        if !names.is_empty() {
            out.push(Changed { kind, names });
        }
    };
    let touched = |file: &str| paths.iter().any(|p| p == file);
    let mut models: Vec<String> = Vec::new();
    for part in &after.parts {
        let Some(model) = part.models.first() else { continue };
        let was = before.part(&part.id).and_then(|p| p.models.first());
        let stamp = |p: &Project, m: &Model| p.index.models.get(&m.read).copied().or_else(|| Stamp::of(&p.path(&m.read)));
        let differs = match was {
            None => true,
            Some(old) => old.read != model.read || stamp(before, old) != stamp(after, model) || touched(&model.read) || touched(&model.file),
        };
        if differs {
            models.push(part.id.clone());
        }
    }
    models.extend(before.parts.iter().filter(|p| !p.models.is_empty() && after.part(&p.id).is_none()).map(|p| p.id.clone()));
    add("model", models);
    let catalog_touched = after.catalog_file.as_deref().is_some_and(touched) || before.catalog_stamp != after.catalog_stamp;
    let imported_changed = after.parts.iter().filter(|part| part.bom_more.contains_key("imports")).any(|part| before.part(&part.id) != Some(part));
    if catalog_touched || before.catalog_file != after.catalog_file || imported_changed {
        let ids: BTreeSet<&str> = before.parts.iter().chain(&after.parts).map(|p| p.id.as_str()).collect();
        add("catalog", ids.into_iter().filter(|id| before.part(id) != after.part(id)).map(str::to_owned).collect());
    }
    let ledger_changes: Vec<_> = after.ledger_paths().filter(|file| touched(file)).collect();
    add("materials", ledger_changes);
    let prints = |p: &Project| -> BTreeMap<String, Option<Stamp>> {
        p.parts.iter().flat_map(|part| part.prints.iter().map(|r| (r.file.clone(), p.index.sliced.get(&r.file).copied().or_else(|| Stamp::of(&p.path(&r.file)))))).collect()
    };
    let (old, new) = (prints(before), prints(after));
    add("print", old.keys().chain(new.keys()).collect::<BTreeSet<_>>().into_iter().filter(|f| old.get(*f) != new.get(*f) || touched(f)).cloned().collect());
    let guides = |p: &Project| -> BTreeMap<String, Option<Stamp>> { p.guides.iter().map(|g| (g.file.clone(), g.stamp)).collect() };
    let (old, new) = (guides(before), guides(after));
    add("guide", old.keys().chain(new.keys()).collect::<BTreeSet<_>>().into_iter().filter(|f| old.get(*f) != new.get(*f) || touched(f)).cloned().collect());
    let changes = |p: &Project| -> BTreeMap<String, Change> { p.changes.iter().map(|c| (c.id.clone(), c.clone())).collect() };
    let (old, new) = (changes(before), changes(after));
    add("change", old.keys().chain(new.keys()).collect::<BTreeSet<_>>().into_iter().filter(|id| old.get(*id) != new.get(*id)).cloned().collect());
    let rules_touched = after.rules.as_ref().is_some_and(|r| touched(&r.file)) || before.rules_stamp != after.rules_stamp || before.rules != after.rules;
    if rules_touched {
        let names = after.rules.as_ref().map(|r| r.file.clone()).or_else(|| before.rules.as_ref().map(|r| r.file.clone()));
        add("rules", names.into_iter().collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_whole_names_ignoring_case() {
        assert!(glob("*", "anything"));
        assert!(glob("tube-*", "Tube-3"));
        assert!(!glob("tube-*", "a-tube-3"));
        assert!(glob("pump-?", "pump-a"));
        assert!(!glob("pump-?", "pump-ab"));
        assert!(glob("*/1", "compressor/1"));
    }

    #[test]
    fn paths_join_inside_the_root() {
        assert_eq!(join("hardware", "cad/a.step").as_deref(), Some("hardware/cad/a.step"));
        assert_eq!(join(".", "./a/../b.stl").as_deref(), Some("b.stl"));
        assert_eq!(join("hardware", "../a.stl").as_deref(), Some("a.stl"));
        assert_eq!(join("", "../a.stl"), None);
        assert_eq!(join("", "/etc/a.stl"), None);
        assert_eq!(id_of("My Project (2)"), "my-project--2-");
    }
}

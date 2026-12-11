//! The one lookup every name a person or an agent types goes through: a link's `NAME`, a
//! request's `name`, a fit's side, a command's `--scene`. [`Names`] is built when the project is
//! read, so a lookup reads no folder; only a path no index holds is looked for on the disk, once.
use crate::{Found, Project, join, walk};
use std::collections::{BTreeSet, HashMap};

/// Which rule of the lookup found a name, in the order they are tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// A part's id, exactly or ignoring ASCII case.
    Id,
    /// A file path from the project root, exactly.
    Path,
    /// A name in the manifest's `[scenes]`.
    Scene,
    /// A part's name or alias, ignoring case and runs of spaces.
    Name,
    /// A model's path from the root without its model extension.
    Stem,
    /// A model's file name, with or without its extension.
    FileName,
}

/// A name one rule matched more than one thing by: what it matched, ids for parts and paths
/// for files.
#[derive(Clone, Debug, PartialEq)]
pub struct Ambiguity {
    pub rule: Rule,
    pub matches: Vec<String>,
}

impl Ambiguity {
    /// What a refusal says: the name, how it matched, and everything it matched.
    pub fn message(&self, name: &str) -> String {
        let n = self.matches.len();
        let how = match self.rule {
            Rule::Id => format!("the id, ignoring case, of {n} parts"),
            Rule::Name => format!("the name or alias of {n} parts"),
            Rule::Stem => format!("the path, less its extension, of {n} models"),
            Rule::FileName => format!("the file name of {n} models"),
            Rule::Path | Rule::Scene => format!("{n} things"),
        };
        format!("{name:?} is {how}: {}", self.matches.join(", "))
    }
}

/// What one name may stand for, before it is handed out as [`Found`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Thing {
    Part(usize),
    File(String),
}

/// The indexes a lookup reads, built from one reading of a project.
#[derive(Clone, Debug, Default)]
pub struct Names {
    ids: HashMap<String, usize>,
    /// Ids lower-cased (ASCII), to the parts that have them.
    ids_folded: HashMap<String, Vec<usize>>,
    /// Names and aliases of catalog parts, folded, to the parts that have them.
    named: HashMap<String, Vec<usize>>,
    /// A model, triangles or sliced file a part names, to that part.
    owners: HashMap<String, usize>,
    scenes: HashMap<String, String>,
    /// Every model file, as its source: `x.step` stands for `x.step.mesh` beside it.
    models: Vec<String>,
    /// A model's path without its model extension, to the models that have it.
    stems: HashMap<String, Vec<String>>,
    /// A model's file name, with and without its extension, to the models that have it.
    files: HashMap<String, Vec<String>>,
}

/// Lower case, every run of white space one space, none at either end.
pub fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A model's path without its model extensions (`cad/x` for `cad/x.step` and `cad/x.step.mesh`).
fn stem_path(path: &str) -> String {
    match walk::folder(path) {
        "" => walk::stem(path).to_owned(),
        folder => format!("{folder}/{}", walk::stem(path)),
    }
}

fn push<K: std::hash::Hash + Eq, V: PartialEq>(map: &mut HashMap<K, Vec<V>>, key: K, value: V) {
    let list = map.entry(key).or_default();
    if !list.contains(&value) {
        list.push(value);
    }
}

impl Names {
    /// The indexes of `project` as it was read.
    pub(crate) fn of(project: &Project) -> Names {
        let mut names = Names::default();
        for (i, part) in project.parts.iter().enumerate() {
            names.ids.entry(part.id.clone()).or_insert(i);
            push(&mut names.ids_folded, part.id.to_ascii_lowercase(), i);
            if !part.other {
                for text in std::iter::once(&part.name).chain(&part.aliases) {
                    push(&mut names.named, fold(text), i);
                }
            }
        }
        for owns_first in [true, false] {
            for other in [false, true] {
                for (i, part) in project.parts.iter().enumerate().filter(|(_, p)| p.other == other) {
                    let paths: Vec<&str> = if owns_first {
                        part.models.first().into_iter().flat_map(|m| [m.file.as_str(), m.read.as_str()]).collect()
                    } else {
                        part.models.iter().flat_map(|m| [m.file.as_str(), m.read.as_str()]).chain(part.prints.iter().map(|r| r.file.as_str())).collect()
                    };
                    for path in paths {
                        names.owners.entry(path.to_owned()).or_insert(i);
                    }
                }
            }
        }
        for scene in &project.config.scenes {
            if let Some(path) = join("", &scene.path) {
                names.scenes.entry(scene.name.clone()).or_insert(path);
            }
        }
        let mut all: BTreeSet<&str> = project.index.models.keys().map(String::as_str).collect();
        all.extend(project.parts.iter().flat_map(|p| &p.models).flat_map(|m| [m.file.as_str(), m.read.as_str()]));
        let sources: BTreeSet<&str> = all.iter().map(|p| walk::companion_of(p).filter(|base| all.contains(base)).unwrap_or(p)).collect();
        for &source in &sources {
            let companion = format!("{source}.mesh");
            push(&mut names.stems, stem_path(source), source.to_owned());
            let base = source.rsplit('/').next().unwrap_or(source);
            push(&mut names.files, base.to_owned(), source.to_owned());
            push(&mut names.files, walk::stem(source).to_owned(), source.to_owned());
            if all.contains(companion.as_str()) {
                push(&mut names.files, format!("{base}.mesh"), source.to_owned());
            }
            names.models.push(source.to_owned());
        }
        names
    }

    /// What a file path from the root stands for: the part that names it, else the file when
    /// it is there.
    fn path(&self, project: &Project, path: &str) -> Option<Thing> {
        if let Some(&i) = self.owners.get(path) {
            return Some(Thing::Part(i));
        }
        let index = &project.index;
        let indexed = [&index.models, &index.sliced, &index.pdfs, &index.guide_facts].iter().any(|m| m.contains_key(path));
        (indexed || on_disk(&project.root, path)).then(|| Thing::File(path.to_owned()))
    }

    /// The things a set of models stands for, each once, with the first path that found it.
    fn models(&self, project: &Project, paths: &[String]) -> Vec<(Thing, String)> {
        let mut out: Vec<(Thing, String)> = Vec::new();
        for path in paths {
            let thing = self.path(project, path).unwrap_or_else(|| Thing::File(path.clone()));
            if !out.iter().any(|(t, _)| *t == thing) {
                out.push((thing, path.clone()));
            }
        }
        out
    }

    pub(crate) fn find<'a>(&self, project: &'a Project, name: &str) -> (Found<'a>, Option<Rule>) {
        let part = |i: usize| Found::Part(&project.parts[i]);
        let hand = |thing: Thing| match thing {
            Thing::Part(i) => Found::Part(&project.parts[i]),
            Thing::File(path) => Found::File(path),
        };
        let ids = |parts: &[usize]| -> Vec<String> {
            let mut ids: Vec<String> = parts.iter().map(|&i| project.parts[i].id.clone()).collect();
            ids.sort();
            ids
        };
        if name.is_empty() {
            return (Found::Nothing, None);
        }
        if let Some(&i) = self.ids.get(name) {
            return (part(i), Some(Rule::Id));
        }
        match self.ids_folded.get(&name.to_ascii_lowercase()).map(Vec::as_slice) {
            Some([i]) => return (part(*i), Some(Rule::Id)),
            Some(many @ [_, _, ..]) => return (Found::Ambiguous(Ambiguity { rule: Rule::Id, matches: ids(many) }), Some(Rule::Id)),
            _ => (),
        }
        if let Some(thing) = join("", name).and_then(|path| self.path(project, &path)) {
            return (hand(thing), Some(Rule::Path));
        }
        if let Some(path) = self.scenes.get(name) {
            return (hand(self.path(project, path).unwrap_or_else(|| Thing::File(path.clone()))), Some(Rule::Scene));
        }
        match self.named.get(&fold(name)).map(Vec::as_slice) {
            Some([i]) => return (part(*i), Some(Rule::Name)),
            Some(many @ [_, _, ..]) => return (Found::Ambiguous(Ambiguity { rule: Rule::Name, matches: ids(many) }), Some(Rule::Name)),
            _ => (),
        }
        for (rule, map, key) in [(Rule::Stem, &self.stems, join("", name)), (Rule::FileName, &self.files, (!name.contains('/')).then(|| name.to_owned()))] {
            let Some(paths) = key.and_then(|k| map.get(&k)) else { continue };
            let mut found = self.models(project, paths);
            return match found.len() {
                1 => (hand(found.remove(0).0), Some(rule)),
                _ => {
                    let mut matches: Vec<String> = found.into_iter().map(|(_, p)| p).collect();
                    matches.sort();
                    (Found::Ambiguous(Ambiguity { rule, matches }), Some(rule))
                }
            };
        }
        (Found::Nothing, None)
    }

    /// Up to five names near `name`, best first: the same text ignoring case or the same stem,
    /// then names that hold it, then the nearest by edit distance.
    pub(crate) fn nearest(&self, project: &Project, name: &str) -> Vec<String> {
        let folded = fold(name);
        if folded.is_empty() {
            return Vec::new();
        }
        let typed_stem = if walk::model_ext(name).is_some() { stem_path(name).to_lowercase() } else { name.to_lowercase() };
        let bare = !name.contains('/');
        // Each candidate with its rank among equals: ids, then aliases and scenes, then names,
        // then files.
        let mut candidates: Vec<(&str, u8)> = Vec::new();
        for part in project.parts.iter().filter(|p| !p.other) {
            candidates.push((&part.id, 0));
            candidates.extend(part.aliases.iter().map(|a| (a.as_str(), 1)));
            candidates.push((&part.name, 2));
        }
        candidates.extend(self.scenes.keys().map(|s| (s.as_str(), 1)));
        candidates.extend(self.models.iter().map(|m| (m.as_str(), 3)));
        let mut scored: Vec<(u8, usize, u8, &str)> = Vec::new();
        for (candidate, rank) in candidates {
            let file = rank == 3;
            let text = fold(candidate);
            let base = candidate.rsplit('/').next().unwrap_or(candidate).to_lowercase();
            let same_stem = file && (stem_path(candidate).to_lowercase() == typed_stem || (bare && walk::stem(candidate).to_lowercase() == typed_stem));
            if text == folded || same_stem {
                scored.push((0, 0, rank, candidate));
            } else if text.contains(&folded) {
                scored.push((1, candidate.chars().count(), rank, candidate));
            } else {
                let mut forms = vec![text.clone()];
                if file && bare {
                    forms.extend([base.clone(), walk::stem(candidate).to_lowercase()]);
                }
                if let Some(d) = forms.iter().filter_map(|form| near(&folded, form)).min() {
                    scored.push((2, d, rank, candidate));
                }
            }
        }
        scored.sort();
        let mut out: Vec<String> = Vec::new();
        for (_, _, _, candidate) in scored {
            if !out.iter().any(|o| fold(o) == fold(candidate)) {
                out.push(candidate.to_owned());
            }
            if out.len() == 5 {
                break;
            }
        }
        out
    }
}

/// Whether `path` is a file under `root` spelled exactly so, on a disk that may ignore case: one
/// stat, and one listing of its folder only when the stat finds it.
fn on_disk(root: &std::path::Path, path: &str) -> bool {
    let full = root.join(path);
    if !full.is_file() {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let parent = full.parent().unwrap_or(root);
    std::fs::read_dir(parent).is_ok_and(|entries| entries.flatten().any(|e| e.file_name().to_str() == Some(name)))
}

/// The edit distance from `a` to `b`, when it is small enough for `b` to be a slip for `a`.
fn near(a: &str, b: &str) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let within = (a.len().max(b.len()) / 2).max(2);
    if a.len().abs_diff(b.len()) > within {
        return None;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(row[j + 1] + 1);
            prev = here;
        }
    }
    (row[b.len()] <= within).then_some(row[b.len()])
}

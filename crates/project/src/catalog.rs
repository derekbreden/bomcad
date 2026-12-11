//! The catalog (`parts.json`): parts, their models, prints, documents and bills of materials,
//! in the spellings PROJECT.md names.
use crate::json::{self, Node};
use crate::{BomItem, Document, Group, Kind, Model, Part, PrintRef, PrintSource, Problem, join, valid_id};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What a catalog file holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// The roots it names, with their lines; `None` when it names none.
    pub roots: Option<Vec<(String, u32)>>,
    pub parts: Vec<Part>,
    pub cost_root: Option<String>,
}

struct Reader<'a> {
    file: &'a str,
    base: &'a str,
    problems: Vec<Problem>,
}

impl Reader<'_> {
    fn problem(&mut self, line: u32, key: &str, message: String) {
        self.problems.push(Problem { file: self.file.into(), line: Some(line), key: Some(key.into()), message });
    }

    fn text(&mut self, node: &Node, key: &str, what: &str) -> Result<String, ()> {
        match node.as_str() {
            Some(s) if !s.trim().is_empty() => Ok(s.to_owned()),
            _ => {
                self.problem(node.line, key, format!("{what} must be text, not {}", node.kind()));
                Err(())
            }
        }
    }

    fn texts(&mut self, node: &Node, key: &str, what: &str) -> Result<Vec<String>, ()> {
        let items: Option<Vec<String>> =
            node.as_array().and_then(|a| a.iter().map(|i| i.as_str().filter(|s| !s.is_empty()).map(str::to_owned)).collect());
        items.ok_or_else(|| self.problem(node.line, key, format!("{what} must be a list of text")))
    }

    fn path(&mut self, node: &Node, key: &str, what: &str) -> Result<String, ()> {
        let text = self.text(node, key, what)?;
        match join(self.base, &text) {
            Some(path) => Ok(path),
            None => {
                self.problem(node.line, key, format!("{what} {text:?} is not a path inside the project"));
                Err(())
            }
        }
    }

    /// One of two spellings of a key; both at once is a problem.
    fn either<'n>(&mut self, object: &'n Node, keys: &[&str], context: &str) -> Option<(&'n Node, String)> {
        let found: Vec<(&Node, &str)> = keys.iter().filter_map(|k| object.get(k).map(|n| (n, *k))).collect();
        if found.len() > 1 {
            let names: Vec<String> = found.iter().map(|(_, k)| format!("{k:?}")).collect();
            self.problem(found[1].0.line, found[1].1, format!("{context} gives {} together; give one", names.join(" and ")));
        }
        found.first().map(|(n, k)| (*n, k.to_string()))
    }

    fn more(object: &Node, known: &[&str]) -> Map<String, Value> {
        object.as_object().unwrap_or_default().iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.to_value())).collect()
    }

    fn list<'n>(&mut self, node: &'n Node, key: &str, what: &str) -> &'n [Node] {
        match node.as_array() {
            Some(items) => items,
            None => {
                self.problem(node.line, key, format!("{what} must be a list, not {}", node.kind()));
                &[]
            }
        }
    }

    fn object<'n>(&mut self, node: &'n Node, key: &str, what: &str) -> Option<&'n Node> {
        if node.as_object().is_some() {
            Some(node)
        } else {
            self.problem(node.line, key, format!("{what} must be an object, not {}", node.kind()));
            None
        }
    }

    fn solids(&mut self, object: &Node, context: &str) -> Vec<String> {
        match self.either(object, &["solids", "bodies"], context) {
            Some((node, key)) => self.texts(node, &key, &key).unwrap_or_default(),
            None => Vec::new(),
        }
    }

    fn model(&mut self, node: &Node) -> Option<Model> {
        let node = self.object(node, "models", "each model")?;
        let file = self.either(node, &["file"], "a model").map(|(n, _)| self.path(n, "file", "a model's file"));
        let Some(Ok(file)) = file else {
            if file.is_none() {
                self.problem(node.line, "models", "a model needs a file".into());
            }
            return None;
        };
        let solids = self.solids(node, "a model");
        let mut groups = Vec::new();
        if let Some(list) = node.get("groups") {
            for g in self.list(list, "groups", "groups").iter() {
                let Some(g) = self.object(g, "groups", "each group") else { continue };
                let name = g.get("name").and_then(|n| self.text(n, "name", "a group's name").ok());
                let solids = self.solids(g, "a group");
                match name {
                    Some(name) if !solids.is_empty() => groups.push(Group { name, solids }),
                    _ => self.problem(g.line, "groups", "a group needs a name and solids".into()),
                }
            }
        }
        if let Some(list) = node.get("componentGroups") {
            for g in self.list(list, "componentGroups", "componentGroups").iter() {
                let Some(g) = self.object(g, "componentGroups", "each component group") else { continue };
                let name = g.get("name").and_then(|n| self.text(n, "name", "a group's name").ok());
                let prefixes = g.get("bodyPrefixes").and_then(|n| self.texts(n, "bodyPrefixes", "bodyPrefixes").ok());
                match (name, prefixes) {
                    (Some(name), Some(prefixes)) if !prefixes.is_empty() => {
                        groups.push(Group { name, solids: prefixes.iter().map(|p| format!("{p}*")).collect() })
                    }
                    _ => self.problem(g.line, "componentGroups", "a component group needs a name and bodyPrefixes".into()),
                }
            }
        }
        let more = Self::more(node, &["file", "solids", "bodies", "groups", "componentGroups"]);
        Some(Model { read: file.clone(), file, solids, groups, units: None, up: None, more })
    }

    fn print(&mut self, node: &Node) -> Option<PrintRef> {
        let node = self.object(node, "prints", "each print")?;
        let Some((file, key)) = self.either(node, &["file", "slice"], "a print") else {
            self.problem(node.line, "prints", "a print needs a file".into());
            return None;
        };
        let written = self.text(file, &key, "a print's file").ok()?;
        let file = if written.contains('/') { self.path(file, &key, "a print's file").ok()? } else { written };
        let plate = self.plate(node)?;
        let title = node.get("title").and_then(|t| self.text(t, "title", "a print's title").ok());
        Some(PrintRef { file, plate, title, from: PrintSource::Catalog, more: Self::more(node, &["file", "slice", "plate", "title"]) })
    }

    fn plate(&mut self, node: &Node) -> Option<u32> {
        match node.get("plate") {
            None => Some(1),
            Some(p) => match p.as_f64() {
                Some(n) if n >= 1.0 && n.fract() == 0.0 && n <= u32::MAX as f64 => Some(n as u32),
                _ => {
                    self.problem(p.line, "plate", "plate must be a whole number from 1".into());
                    None
                }
            },
        }
    }

    fn document(&mut self, node: &Node) -> Option<Document> {
        let node = self.object(node, "documents", "each document")?;
        let Some((file, key)) = self.either(node, &["file", "path"], "a document") else {
            self.problem(node.line, "documents", "a document needs a file".into());
            return None;
        };
        let file = self.path(file, &key, "a document's file").ok()?;
        let title = match node.get("title") {
            Some(t) => self.text(t, "title", "a document's title").ok()?,
            None => file.rsplit('/').next().unwrap_or(&file).to_owned(),
        };
        Some(Document { title, file, more: Self::more(node, &["title", "file", "path"]) })
    }

    fn bom_item(&mut self, node: &Node) -> Option<BomItem> {
        let node = self.object(node, "bom", "each bom entry")?;
        let Some((part, key)) = self.either(node, &["part", "material"], "a bom entry") else {
            self.problem(node.line, "bom", "a bom entry needs a part".into());
            return None;
        };
        let part = self.text(part, &key, "a bom entry's part").ok()?;
        let quantity = match node.get("quantity") {
            None => {
                self.problem(node.line, "quantity", format!("the bom entry for {part:?} needs a quantity"));
                return None;
            }
            Some(q) => match q.as_f64() {
                Some(n) if n > 0.0 => n,
                _ => {
                    self.problem(q.line, "quantity", format!("the quantity of {part:?} must be a number above 0"));
                    return None;
                }
            },
        };
        let unit = match node.get("unit") {
            Some(u) => self.text(u, "unit", "unit").ok()?,
            None => "ea".into(),
        };
        let solids = self.solids(node, "a bom entry");
        let note = node.get("note").and_then(|n| self.text(n, "note", "note").ok());
        Some(BomItem {
            part,
            quantity,
            unit,
            solids,
            note,
            more: Self::more(node, &["part", "material", "quantity", "unit", "solids", "bodies", "note"]),
            line: Some(node.line),
        })
    }

    fn part(&mut self, node: &Node) -> Option<Part> {
        let node = self.object(node, "parts", "each part")?;
        let id = match node.get("id") {
            None => {
                self.problem(node.line, "id", "a part needs an id".into());
                return None;
            }
            Some(id) => self.text(id, "id", "id").ok()?,
        };
        if !valid_id(&id) {
            self.problem(node.get("id").map_or(node.line, |n| n.line), "id", format!("part id {id:?} must be letters, digits, -, _ and ."));
            return None;
        }
        let mut description = node.get("description").and_then(|d| self.text(d, "description", "description").ok());
        let name = match self.either(node, &["name", "shortName", "short_name"], &format!("part {id}")) {
            Some((n, key)) => self.text(n, &key, &key).ok(),
            None => description.take(),
        };
        let Some(name) = name else {
            self.problem(node.line, "name", format!("part {id} needs a name (or a description)"));
            return None;
        };
        let kind = match node.get("kind") {
            None => {
                self.problem(node.line, "kind", format!("part {id} needs a kind: assembly, made, bought or tool"));
                Kind::Other
            }
            Some(k) => match k.as_str().map(Kind::read) {
                Some(Some(kind)) => kind,
                _ => {
                    self.problem(k.line, "kind", format!("part {id}: kind {} is not assembly, made, bought or tool", k.to_value()));
                    Kind::Other
                }
            },
        };
        let aliases = node.get("aliases").and_then(|a| self.texts(a, "aliases", "aliases").ok()).unwrap_or_default();
        let models = match node.get("models") {
            Some(list) => self.list(list, "models", "models").iter().filter_map(|m| self.model(m)).collect(),
            None => Vec::new(),
        };
        let prints = match node.get("prints") {
            Some(list) => self.list(list, "prints", "prints").iter().filter_map(|p| self.print(p)).collect(),
            None => Vec::new(),
        };
        let documents = match node.get("documents") {
            Some(list) => self.list(list, "documents", "documents").iter().filter_map(|d| self.document(d)).collect(),
            None => Vec::new(),
        };
        let (bom, bom_more) = match node.get("bom") {
            None => (Vec::new(), Map::new()),
            Some(b) if b.as_array().is_some() => (b.as_array().unwrap().iter().filter_map(|i| self.bom_item(i)).collect(), Map::new()),
            Some(b) => match b.get("items") {
                Some(items) => {
                    let list = self.list(items, "items", "bom items");
                    (list.iter().filter_map(|i| self.bom_item(i)).collect(), Self::more(b, &["items"]))
                }
                None => {
                    self.problem(b.line, "bom", "bom must be a list, or an object with items".into());
                    (Vec::new(), Map::new())
                }
            },
        };
        let maker_number = self.either(node, &["maker_number", "manufacturer_number"], &format!("part {id}")).and_then(|(n, key)| self.text(n, &key, &key).ok());
        let known = [
            "id", "name", "shortName", "short_name", "description", "kind", "aliases", "models", "prints", "documents", "bom",
            "maker_number", "manufacturer_number",
        ];
        Some(Part {
            id,
            name,
            description,
            kind,
            aliases,
            models,
            prints,
            documents,
            bom,
            bom_more,
            maker_number,
            more: Self::more(node, &known),
            line: Some(node.line),
            folder: None,
            other: false,
        })
    }
}

/// Reads a catalog's text. `file` is how problems name it; `base` is the folder, from the
/// project root, its paths are relative to.
pub fn read(text: &str, file: &str, base: &str) -> (Option<Catalog>, Vec<Problem>) {
    let mut reader = Reader { file, base, problems: Vec::new() };
    let top = match json::parse(text) {
        Ok(node) => node,
        Err(e) => {
            reader.problems.push(Problem { file: file.into(), line: Some(e.line), key: None, message: format!("not JSON: {}", e.message) });
            return (None, reader.problems);
        }
    };
    if top.as_object().is_none() {
        reader.problem(top.line, "", "a catalog is a JSON object with schema and parts".into());
        return (None, reader.problems);
    }
    match top.get("schema") {
        Some(s) if s.as_f64() == Some(1.0) => (),
        Some(s) => {
            reader.problem(s.line, "schema", format!("schema {} is not one this reader knows; it reads schema 1", s.to_value()));
            return (None, reader.problems);
        }
        None => {
            reader.problem(top.line, "schema", "a catalog needs \"schema\": 1".into());
            return (None, reader.problems);
        }
    }
    let mut catalog = Catalog { cost_root: top.get("cost_root").and_then(Node::as_str).map(str::to_owned), ..Catalog::default() };
    if let Some(roots) = top.get("roots") {
        let items = reader.list(roots, "roots", "roots");
        catalog.roots = Some(items.iter().filter_map(|r| reader.text(r, "roots", "a root").ok().map(|id| (id, r.line))).collect());
    }
    let parts = match reader.either(&top, &["parts", "materials"], "the catalog") {
        Some((list, key)) => reader.list(list, &key, &key),
        None => {
            reader.problem(top.line, "parts", "a catalog needs parts".into());
            &[]
        }
    };
    for node in parts {
        if let Some(part) = reader.part(node) {
            if catalog.parts.iter().any(|p| p.id == part.id) {
                reader.problem(node.line, "id", format!("part id {:?} is used twice", part.id));
                continue;
            }
            catalog.parts.push(part);
        }
    }
    (Some(catalog), reader.problems)
}

/// Problems of the catalog as a whole: bom entries and roots naming no part, and parts that
/// contain themselves.
pub fn integrity(catalog: &Catalog, file: &str) -> Vec<Problem> {
    let ids: BTreeMap<&str, &Part> = catalog.parts.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut problems = Vec::new();
    for (root, line) in catalog.roots.iter().flatten() {
        if !ids.contains_key(root.as_str()) {
            problems.push(Problem { file: file.into(), line: Some(*line), key: Some("roots".into()), message: format!("root {root:?} is not a part") });
        }
    }
    for part in &catalog.parts {
        for item in &part.bom {
            if !ids.contains_key(item.part.as_str()) {
                problems.push(Problem {
                    file: file.into(),
                    line: item.line,
                    key: Some("bom".into()),
                    message: format!("part {} lists {:?} in its bom, and no part has that id", part.id, item.part),
                });
            }
        }
    }
    for cycle in cycles(catalog) {
        let first = ids[cycle[0].as_str()];
        problems.push(Problem {
            file: file.into(),
            line: first.line,
            key: Some("bom".into()),
            message: format!("part {} contains itself: {}", cycle[0], cycle.join(" → ")),
        });
    }
    problems
}

/// Each loop in the bills of materials, once, from its smallest id round to it again.
pub fn cycles(catalog: &Catalog) -> Vec<Vec<String>> {
    let edges: BTreeMap<&str, Vec<&str>> =
        catalog.parts.iter().map(|p| (p.id.as_str(), p.bom.iter().map(|i| i.part.as_str()).collect())).collect();
    let mut found: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    fn walk<'a>(
        id: &'a str,
        edges: &BTreeMap<&'a str, Vec<&'a str>>,
        path: &mut Vec<&'a str>,
        done: &mut BTreeSet<&'a str>,
        found: &mut BTreeSet<Vec<String>>,
    ) {
        if let Some(at) = path.iter().position(|p| *p == id) {
            let mut cycle: Vec<&str> = path[at..].to_vec();
            let start = (0..cycle.len()).min_by_key(|i| cycle[*i]).unwrap_or(0);
            cycle.rotate_left(start);
            let mut names: Vec<String> = cycle.iter().map(|s| s.to_string()).collect();
            names.push(cycle[0].to_owned());
            found.insert(names);
            return;
        }
        if done.contains(id) {
            return;
        }
        path.push(id);
        for next in edges.get(id).into_iter().flatten() {
            walk(next, edges, path, done, found);
        }
        path.pop();
        done.insert(id);
    }
    for id in edges.keys() {
        walk(id, &edges, &mut Vec::new(), &mut done, &mut found);
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Catalog {
        let (catalog, problems) = read(text, "parts.json", ".");
        assert_eq!(problems, vec![], "{text}");
        catalog.unwrap()
    }

    #[test]
    fn the_spec_example_reads() {
        let catalog = one(
            r#"{
  "schema": 1,
  "roots": ["BVM-0001"],
  "parts": [
    {
      "id": "BVM-0001",
      "name": "Bench valve module",
      "kind": "assembly",
      "models": [{ "file": "cad/assembly.glb" }],
      "bom": [
        { "part": "BVM-0002", "quantity": 1 },
        { "part": "BVM-0004", "quantity": 4, "solids": ["oring-*"] }
      ]
    },
    {
      "id": "BVM-0002",
      "name": "Manifold block",
      "description": "Manifold block, 6061-T6, anodized",
      "kind": "made",
      "aliases": ["manifold"],
      "models": [{ "file": "cad/manifold.step" }],
      "documents": [{ "title": "Drawing", "file": "drawings/manifold.pdf" }]
    },
    { "id": "BVM-0004", "name": "O-ring, FKM, dash 012", "kind": "bought", "maker_number": "AS568-012" }
  ]
}"#,
        );
        assert_eq!(catalog.roots, Some(vec![("BVM-0001".into(), 3)]));
        let [a, m, o] = &catalog.parts[..] else { panic!() };
        assert_eq!((a.kind, a.line), (Kind::Assembly, Some(5)));
        assert_eq!(a.bom[1].part, "BVM-0004");
        assert_eq!((a.bom[1].quantity, a.bom[1].unit.as_str()), (4.0, "ea"));
        assert_eq!(a.bom[1].solids, ["oring-*"]);
        assert_eq!(m.description.as_deref(), Some("Manifold block, 6061-T6, anodized"));
        assert_eq!(m.aliases, ["manifold"]);
        assert_eq!(m.models[0].file, "cad/manifold.step");
        assert_eq!((m.documents[0].title.as_str(), m.documents[0].file.as_str()), ("Drawing", "drawings/manifold.pdf"));
        assert_eq!(o.maker_number.as_deref(), Some("AS568-012"));
        assert!(integrity(&catalog, "parts.json").is_empty());
    }

    #[test]
    fn every_accepted_spelling_reads_as_its_name() {
        let catalog = one(
            r#"{"schema": 1, "materials": [
  {"id": "A-1", "shortName": "Frame", "description": "Frame, welded steel", "kind": "manufactured",
   "models": [{"file": "frame.step", "bodies": ["frame-*"],
               "componentGroups": [{"name": "Wiring", "bodyPrefixes": ["wire-", "terminal-"]}]}],
   "documents": [{"title": "Weld map", "path": "docs/weld.pdf"}],
   "bom": {"scope": "the frame", "items": [{"material": "A-2", "quantity": 2, "unit": "m", "bodies": ["tube-*"], "note": "cut"}]}},
  {"id": "A-2", "short_name": "Tube", "kind": "purchased", "manufacturer_number": "T-25"},
  {"id": "A-3", "description": "Jig plate", "kind": "tooling"},
  {"id": "A-4", "description": "Test bench", "kind": "equipment", "context": {"room": 2}}
]}"#,
        );
        let [frame, tube, jig, bench] = &catalog.parts[..] else { panic!() };
        assert_eq!((frame.name.as_str(), frame.description.as_deref(), frame.kind), ("Frame", Some("Frame, welded steel"), Kind::Made));
        assert_eq!(frame.models[0].solids, ["frame-*"]);
        assert_eq!(frame.models[0].groups, vec![Group { name: "Wiring".into(), solids: vec!["wire-*".into(), "terminal-*".into()] }]);
        assert_eq!(frame.documents[0].file, "docs/weld.pdf");
        let item = &frame.bom[0];
        assert_eq!((item.part.as_str(), item.quantity, item.unit.as_str(), item.note.as_deref()), ("A-2", 2.0, "m", Some("cut")));
        assert_eq!(item.solids, ["tube-*"]);
        assert_eq!(frame.bom_more["scope"], "the frame");
        assert_eq!((tube.name.as_str(), tube.kind, tube.maker_number.as_deref()), ("Tube", Kind::Bought, Some("T-25")));
        assert_eq!((jig.name.as_str(), jig.description.as_deref(), jig.kind), ("Jig plate", None, Kind::Tool));
        assert_eq!(bench.kind, Kind::Tool);
        assert_eq!(bench.more["context"]["room"], 2);
    }

    #[test]
    fn paths_are_taken_from_the_base() {
        let (catalog, problems) = read(r#"{"schema": 1, "parts": [{"id": "a", "name": "A", "kind": "made", "models": [{"file": "cad/a.step"}, {"file": "../../out.step"}]}]}"#, "ledger/parts.json", "hardware");
        assert_eq!(catalog.unwrap().parts[0].models.iter().map(|m| m.file.as_str()).collect::<Vec<_>>(), ["hardware/cad/a.step"]);
        assert_eq!(problems[0].message, "a model's file \"../../out.step\" is not a path inside the project");
    }

    #[test]
    fn problems_name_their_lines() {
        let text = r#"{
  "schema": 1,
  "parts": [
    {"id": "a", "name": "A", "kind": "made"},
    {"id": "b", "name": "B", "kind": "reference"},
    {"id": "a", "name": "A again", "kind": "made"},
    {"name": "No id", "kind": "made"},
    {"id": "c", "kind": "made"},
    {"id": "d", "name": "D", "kind": "assembly", "bom": [
      {"part": "a"},
      {"part": "a", "quantity": 0}
    ]},
    {"id": "e/f", "name": "E", "kind": "made"}
  ]
}"#;
        let (catalog, problems) = read(text, "parts.json", ".");
        let lines: Vec<(Option<u32>, &str)> = problems.iter().map(|p| (p.line, p.key.as_deref().unwrap_or(""))).collect();
        assert_eq!(lines, [(Some(5), "kind"), (Some(6), "id"), (Some(7), "id"), (Some(8), "name"), (Some(10), "quantity"), (Some(11), "quantity"), (Some(13), "id")]);
        let ids: Vec<&str> = catalog.as_ref().unwrap().parts.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "d"]);
        assert_eq!(catalog.unwrap().parts[1].kind, Kind::Other);
        let (catalog, problems) = read("{\n  \"schema\": 2,\n  \"parts\": []\n}", "parts.json", ".");
        assert!(catalog.is_none());
        assert_eq!(problems[0].line, Some(2));
    }

    #[test]
    fn dangling_ids_and_loops_are_caught() {
        let catalog = one(
            r#"{"schema": 1, "roots": ["top", "ghost"], "parts": [
{"id": "top", "name": "Top", "kind": "assembly", "bom": [{"part": "mid", "quantity": 1}, {"part": "missing", "quantity": 2}]},
{"id": "mid", "name": "Mid", "kind": "assembly", "bom": [{"part": "low", "quantity": 1}]},
{"id": "low", "name": "Low", "kind": "assembly", "bom": [{"part": "mid", "quantity": 1}]},
{"id": "self", "name": "Self", "kind": "assembly", "bom": [{"part": "self", "quantity": 1}]}
]}"#,
        );
        assert_eq!(cycles(&catalog), vec![vec!["low", "mid", "low"], vec!["self", "self"]]);
        let messages: Vec<(Option<u32>, String)> = integrity(&catalog, "parts.json").into_iter().map(|p| (p.line, p.message)).collect();
        assert_eq!(
            messages,
            [
                (Some(1), "root \"ghost\" is not a part".to_owned()),
                (Some(2), "part top lists \"missing\" in its bom, and no part has that id".to_owned()),
                (Some(4), "part low contains itself: low → mid → low".to_owned()),
                (Some(5), "part self contains itself: self → self".to_owned()),
            ]
        );
    }
}

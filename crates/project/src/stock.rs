//! The stock file (`stock.json`): how many of each part are on hand, on order and reserved.
use crate::json::{self, Json, Node};
use crate::{Part, Problem};
use std::collections::BTreeSet;

/// The stock file read when `[stock] file` names none.
pub const FILE: &str = "stock.json";

/// One part's balance, in the part's unit.
#[derive(Clone, Debug, PartialEq)]
pub struct StockEntry {
    pub part: String,
    /// `None` when no count is recorded, which is not 0.
    pub on_hand: Option<f64>,
    pub on_order: f64,
    pub reserved: f64,
    /// The date it was last counted.
    pub counted: Option<String>,
    pub estimated: bool,
    pub location: Option<String>,
    pub note: Option<String>,
    pub line: u32,
}

/// What a stock file holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Stock {
    /// From the root.
    pub file: String,
    pub entries: Vec<StockEntry>,
}

impl Stock {
    pub fn entry(&self, part: &str) -> Option<&StockEntry> {
        self.entries.iter().find(|e| e.part == part)
    }
}

/// Whether a stock file's text is a ledger of `resources` (PROJECT.md, "A ledger kept as
/// Markdown tables") rather than a list of parts' balances.
pub fn is_ledger(top: &Node) -> bool {
    top.get("resources").is_some() && top.get("stock").is_none()
}

/// The shape a stock file takes, for messages.
const SHAPE: &str = r#"{"schema": 1, "stock": [{"part": "<part id>", "on_hand": 12}]}"#;

/// The keys a stock entry takes.
const KEYS: [&str; 8] = ["part", "on_hand", "on_order", "reserved", "counted", "estimated", "location", "note"];

/// Reads a stock file's text against the catalog's parts. `None` when it is not a stock file
/// of parts, which is reported, except a ledger of `resources` when `ledger` says the ledger
/// beside the catalog reads this file.
pub fn read(text: &str, file: &str, parts: &[Part], ledger: bool) -> (Option<Stock>, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut problem = |line: u32, key: &str, message: String| problems.push(Problem { file: file.into(), line: Some(line), key: Some(key.into()), message });
    let top = match json::parse(text) {
        Ok(top) => top,
        Err(e) => {
            problem(e.line, "", format!("not JSON: {}", e.message));
            return (None, problems);
        }
    };
    if top.as_object().is_none() {
        problem(top.line, "", format!("a stock file is a JSON object such as {SHAPE}, not {}", top.kind()));
        return (None, problems);
    }
    if is_ledger(&top) {
        if !ledger {
            problem(top.line, "resources", format!("this stock file lists resources, which bomcad reads only from a ledger's stock.json beside the catalog; give each part's balance as {SHAPE}"));
        }
        return (None, problems);
    }
    match top.get("schema") {
        Some(s) if s.as_f64() == Some(1.0) => (),
        Some(s) => {
            problem(s.line, "schema", format!("schema {} is not one this reader knows; it reads schema 1", s.to_value()));
            return (None, problems);
        }
        None => {
            problem(top.line, "schema", format!("a stock file needs \"schema\": 1, as in {SHAPE}"));
            return (None, problems);
        }
    }
    let list = match top.get("stock") {
        Some(list) => match list.as_array() {
            Some(items) => items,
            None => {
                problem(list.line, "stock", format!("stock must be a list of parts' balances, as in {SHAPE}, not {}", list.kind()));
                return (None, problems);
            }
        },
        None => {
            problem(top.line, "stock", format!("a stock file needs stock: a list of parts' balances, as in {SHAPE}"));
            return (None, problems);
        }
    };
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for node in list {
        if node.as_object().is_none() {
            problem(node.line, "stock", format!("each stock entry must be an object, not {}", node.kind()));
            continue;
        }
        let Some(part) = node.get("part").and_then(Node::as_str).filter(|s| !s.trim().is_empty()) else {
            problem(node.line, "part", "a stock entry needs part: the id of a part".into());
            continue;
        };
        if !parts.iter().any(|p| p.id == part) {
            problem(node.line, "part", format!("{part:?} is not a part"));
            continue;
        }
        if !seen.insert(part.to_owned()) {
            problem(node.line, "part", format!("{part} is listed twice; give one balance for each part"));
            continue;
        }
        for (key, value) in node.as_object().unwrap_or_default() {
            if !KEYS.contains(&key.as_str()) {
                problem(value.line, key, format!("unknown key {key:?}; a stock entry takes {}", KEYS.join(", ")));
            }
        }
        let mut clean = true;
        let mut quantity = |key: &str| -> Option<f64> {
            let value = node.get(key)?;
            match value.as_f64() {
                Some(n) if n.is_finite() && n >= 0.0 => Some(n),
                _ if value.json == Json::Null && key == "on_hand" => None,
                _ => {
                    problem(value.line, key, format!("the {key} of {part} must be a number, 0 or more"));
                    clean = false;
                    None
                }
            }
        };
        let on_hand = quantity("on_hand");
        let on_order = quantity("on_order").unwrap_or(0.0);
        let reserved = quantity("reserved").unwrap_or(0.0);
        let mut text = |key: &str| -> Option<String> {
            let value = node.get(key)?;
            match value.as_str() {
                Some(s) if !s.trim().is_empty() => Some(s.to_owned()),
                _ => {
                    problem(value.line, key, format!("the {key} of {part} must be text"));
                    None
                }
            }
        };
        let counted = text("counted");
        let location = text("location");
        let estimated = match node.get("estimated") {
            None => false,
            Some(Node { json: Json::Bool(b), .. }) => *b,
            Some(value) => {
                problem(value.line, "estimated", format!("the estimated of {part} must be true or false"));
                false
            }
        };
        if !clean {
            continue;
        }
        let note = node.get("note").and_then(Node::as_str).map(str::to_owned);
        entries.push(StockEntry { part: part.to_owned(), on_hand, on_order, reserved, counted, estimated, location, note, line: node.line });
    }
    (Some(Stock { file: file.into(), entries }), problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(ids: &[&str]) -> Vec<Part> {
        let text = format!(
            "{{\"schema\": 1, \"parts\": [{}]}}",
            ids.iter().map(|id| format!("{{\"id\": \"{id}\", \"name\": \"{id}\", \"kind\": \"bought\"}}")).collect::<Vec<_>>().join(",")
        );
        crate::catalog::read(&text, "parts.json", ".").0.unwrap().parts
    }

    #[test]
    fn balances_read_with_their_defaults() {
        let text = r#"{ "schema": 1,
  "stock": [
    { "part": "screw", "on_hand": 12, "on_order": 100, "reserved": 2,
      "counted": "2026-12-08", "estimated": true, "location": "Drawer 3", "note": "bin A4" },
    { "part": "resin" }
  ] }"#;
        let (stock, problems) = read(text, "stock.json", &parts(&["screw", "resin"]), false);
        assert_eq!(problems, vec![]);
        let stock = stock.unwrap();
        let screw = stock.entry("screw").unwrap();
        assert_eq!((screw.on_hand, screw.on_order, screw.reserved, screw.estimated), (Some(12.0), 100.0, 2.0, true));
        assert_eq!((screw.counted.as_deref(), screw.location.as_deref(), screw.line), (Some("2026-12-08"), Some("Drawer 3"), 3));
        assert_eq!(screw.note.as_deref(), Some("bin A4"));
        let resin = stock.entry("resin").unwrap();
        assert_eq!(resin.on_hand, None, "no count recorded is unknown, not 0");
        assert_eq!((resin.on_order, resin.reserved, resin.estimated), (0.0, 0.0, false));
    }

    #[test]
    fn problems_name_their_lines() {
        let text = r#"{
  "schema": 1,
  "stock": [
    { "part": "screw", "on_hand": 4 },
    { "part": "ghost", "on_hand": 1 },
    { "part": "screw", "on_hand": 9 },
    { "on_hand": 3 },
    { "part": "resin", "on_hand": -2 },
    { "part": "nut", "estimated": "yes" },
    { "part": "bolt", "quantity": 5 }
  ]
}"#;
        let (stock, problems) = read(text, "stock.json", &parts(&["screw", "resin", "nut", "bolt"]), false);
        let lines: Vec<(Option<u32>, &str)> = problems.iter().map(|p| (p.line, p.key.as_deref().unwrap_or(""))).collect();
        assert_eq!(lines, [(Some(5), "part"), (Some(6), "part"), (Some(7), "part"), (Some(8), "on_hand"), (Some(9), "estimated"), (Some(10), "quantity")]);
        assert!(problems.iter().all(|p| p.file == "stock.json"));
        assert_eq!(problems[1].message, "screw is listed twice; give one balance for each part");
        let stock = stock.unwrap();
        assert_eq!(stock.entries.iter().map(|e| e.part.as_str()).collect::<Vec<_>>(), ["screw", "nut", "bolt"]);
        assert_eq!(stock.entry("screw").unwrap().on_hand, Some(4.0), "the first balance stands");
    }

    #[test]
    fn a_ledger_of_resources_is_left_to_its_own_reader() {
        let ledger = r#"{"schema": 1, "resources": [{"id": "nuts"}]}"#;
        assert_eq!(read(ledger, "stock.json", &[], true), (None, vec![]));
        let (stock, problems) = read(ledger, "stock.json", &[], false);
        assert!(stock.is_none());
        assert_eq!(problems[0].key.as_deref(), Some("resources"));
    }

    #[test]
    fn every_other_shape_is_reported_with_the_one_expected() {
        for text in [r#"{"stock": []}"#, r#"[{"part": "a", "on_hand": 1}]"#, r#"{"schema": 1, "items": []}"#, r#"{"schema": 1, "stock": {"a": 3}}"#, "a: 3"] {
            let (stock, problems) = read(text, "stock.json", &[], false);
            assert!(stock.is_none(), "{text}");
            assert_eq!(problems.len(), 1, "{text}");
            assert!(problems[0].message.contains(r#""schema": 1"#) || problems[0].message.starts_with("not JSON"), "{}", problems[0].message);
        }
    }
}

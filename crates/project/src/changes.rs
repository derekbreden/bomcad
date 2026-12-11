//! Recorded changes: `changes/<id>/entry.md` with front matter, prose and before-and-after pictures.
use crate::Problem;
use serde_json::{Map, Value};
use std::path::Path;

/// One before-and-after pair: `<label>-before.<ext>` and `<label>-after.<ext>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    /// What the two pictures' names share before `-before` and `-after`.
    pub label: String,
    /// The label's leading number (`2` for `2` or `2-side`), when it has one.
    pub number: Option<u32>,
    /// The view's caption in `views.json`, when it gives one.
    pub caption: Option<String>,
    /// Paths from the project root.
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The folder's name.
    pub id: String,
    /// The folder, from the project root.
    pub dir: String,
    pub title: String,
    pub date: Option<String>,
    pub commit: Option<String>,
    pub parts: Vec<String>,
    /// Front matter keys bomcad does not name.
    pub more: Map<String, Value>,
    /// The prose after the front matter.
    pub body: String,
    pub pairs: Vec<Pair>,
    /// `views.json`, when present.
    pub views: Option<Value>,
}

const PICTURES: [&str; 4] = ["webp", "png", "jpg", "jpeg"];

fn value(text: &str) -> Value {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        return Value::Array(inner.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| Value::String(unquote(s).to_owned())).collect());
    }
    Value::String(unquote(text).to_owned())
}

fn unquote(text: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(q).and_then(|t| t.strip_suffix(q)) {
            return inner;
        }
    }
    text
}

/// Reads one `entry.md`. `file` is how problems name it.
pub fn read_entry(text: &str, id: &str, dir: &str, file: &str) -> Result<Change, Problem> {
    let problem = |line: u32, key: Option<&str>, message: String| Problem { file: file.into(), line: Some(line), key: key.map(str::to_owned), message };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(problem(1, None, "a change's entry.md begins with front matter between --- lines".into()));
    }
    let mut fields: Map<String, Value> = Map::new();
    let mut lines_of: Vec<(String, u32)> = Vec::new();
    let mut closed = None;
    for (index, line) in text.lines().enumerate().skip(1) {
        let number = index as u32 + 1;
        if line.trim_end() == "---" {
            closed = Some(index);
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            return Err(problem(number, None, format!("front matter lines are key: value, not {line:?}")));
        };
        let key = key.trim().to_owned();
        if fields.contains_key(&key) {
            return Err(problem(number, Some(&key), format!("{key} is given twice")));
        }
        lines_of.push((key.clone(), number));
        fields.insert(key, value(rest));
    }
    let Some(closed) = closed else {
        return Err(problem(1, None, "the front matter is not closed by a --- line".into()));
    };
    let body: String = text.lines().skip(closed + 1).collect::<Vec<_>>().join("\n").trim().to_owned();
    let line_of = |key: &str| lines_of.iter().find(|(k, _)| k == key).map_or(1, |(_, n)| *n);
    let text_field = |fields: &mut Map<String, Value>, key: &str| -> Result<Option<String>, Problem> {
        match fields.remove(key) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s)),
            Some(_) => Err(problem(line_of(key), Some(key), format!("{key} must be one line of text"))),
        }
    };
    let title = text_field(&mut fields, "title")?.ok_or_else(|| problem(1, Some("title"), "a change needs a title".into()))?;
    let date = text_field(&mut fields, "date")?;
    let commit = text_field(&mut fields, "commit")?;
    let parts = match fields.remove("parts") {
        None => Vec::new(),
        Some(Value::Array(items)) => items.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::String(one)) => vec![one],
        Some(_) => Vec::new(),
    };
    Ok(Change { id: id.into(), dir: dir.into(), title, date, commit, parts, more: fields, body, pairs: Vec::new(), views: None })
}

/// The leading number of a label: its digits before the first `-`, or all of it.
fn leading_number(label: &str) -> Option<u32> {
    label.split('-').next().filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// The views `views.json` lists, in its order: the file is a list, or an object whose `views` is.
fn listed_views(views: Option<&Value>) -> &[Value] {
    match views {
        Some(Value::Array(items)) => items,
        Some(Value::Object(object)) => object.get("views").and_then(Value::as_array).map_or(&[], Vec::as_slice),
        _ => &[],
    }
}

/// Whether a view of `views.json` is the pair: by its `name` (the label), its `pair` (the
/// number), or its `before` or `after` file name.
fn names_pair(view: &Value, pair: &Pair) -> bool {
    let file = |side: &Option<String>| side.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p).to_owned());
    view.get("name").and_then(Value::as_str) == Some(pair.label.as_str())
        || (pair.number.is_some() && view.get("pair").and_then(Value::as_u64) == pair.number.map(u64::from))
        || [("before", &pair.before), ("after", &pair.after)].iter().any(|(key, side)| file(side).is_some_and(|f| view.get(*key).and_then(Value::as_str) == Some(f.as_str())))
}

/// The pictures in a change's folder, paired by the label their names share: first in the
/// order `views` lists them, with its captions, then by leading number and label.
fn pairs(dir: &Path, relative: &str, views: Option<&Value>) -> Vec<Pair> {
    let mut pairs: Vec<Pair> = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        let Some((stem, ext)) = name.rsplit_once('.') else { continue };
        if !PICTURES.contains(&ext.to_ascii_lowercase().as_str()) {
            continue;
        }
        let (label, after) = match (stem.strip_suffix("-before"), stem.strip_suffix("-after")) {
            (Some(label), _) => (label, false),
            (_, Some(label)) => (label, true),
            _ => continue,
        };
        if label.is_empty() {
            continue;
        }
        let at = match pairs.iter().position(|p| p.label == label) {
            Some(at) => at,
            None => {
                pairs.push(Pair { label: label.to_owned(), number: leading_number(label), caption: None, before: None, after: None });
                pairs.len() - 1
            }
        };
        let path = Some(format!("{relative}/{name}"));
        if after {
            pairs[at].after = path;
        } else {
            pairs[at].before = path;
        }
    }
    let listed = listed_views(views);
    let place = |pair: &Pair| listed.iter().position(|v| names_pair(v, pair));
    for pair in &mut pairs {
        pair.caption = place(pair).and_then(|i| listed[i].get("caption")).and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
    }
    pairs.sort_by(|a, b| {
        let key = |p: &Pair| (place(p).unwrap_or(usize::MAX), p.number.unwrap_or(u32::MAX), p.label.clone());
        key(a).cmp(&key(b))
    });
    pairs
}

/// Every change under `dir` (from the root), newest first.
pub fn read_all(root: &Path, dir: &str) -> (Vec<Change>, Vec<Problem>) {
    let mut changes = Vec::new();
    let mut problems = Vec::new();
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else { return (changes, problems) };
    for entry in entries.flatten() {
        let Ok(id) = entry.file_name().into_string() else { continue };
        let folder = entry.path();
        let entry_md = folder.join("entry.md");
        if id.starts_with('.') || !entry_md.is_file() {
            continue;
        }
        let relative = format!("{dir}/{id}");
        let file = format!("{relative}/entry.md");
        let text = match std::fs::read_to_string(&entry_md) {
            Ok(text) => text,
            Err(e) => {
                problems.push(Problem { file, line: None, key: None, message: format!("cannot read: {e}") });
                continue;
            }
        };
        match read_entry(&text, &id, &relative, &file) {
            Ok(mut change) => {
                let views = folder.join("views.json");
                if views.is_file() {
                    match std::fs::read_to_string(&views).map_err(|e| e.to_string()).and_then(|t| crate::json::parse(&t).map_err(|e| format!("line {}: {}", e.line, e.message))) {
                        Ok(node) => change.views = Some(node.to_value()),
                        Err(e) => problems.push(Problem { file: format!("{relative}/views.json"), line: None, key: None, message: format!("not JSON: {e}") }),
                    }
                }
                change.pairs = pairs(&folder, &relative, change.views.as_ref());
                changes.push(change);
            }
            Err(problem) => problems.push(problem),
        }
    }
    changes.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.id.cmp(&a.id)));
    (changes, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_reads() {
        let text = "---\ntitle: Handholds moved behind the seam\ndate: 2026-12-09T15:30:00-06:00\ncommit: 2527c01\nparts: [BVM-0002, \"BVM-0003\"]\nreviewer: someone\n---\n\nThe handholds sat on the seam.\n";
        let change = read_entry(text, "2026-12-09-1530-handholds", "changes/2026-12-09-1530-handholds", "entry.md").unwrap();
        assert_eq!(change.title, "Handholds moved behind the seam");
        assert_eq!(change.date.as_deref(), Some("2026-12-09T15:30:00-06:00"));
        assert_eq!(change.commit.as_deref(), Some("2527c01"));
        assert_eq!(change.parts, ["BVM-0002", "BVM-0003"]);
        assert_eq!(change.more["reviewer"], "someone");
        assert_eq!(change.body, "The handholds sat on the seam.");
    }

    #[test]
    fn a_bad_entry_says_where() {
        let e = read_entry("title: x\n", "a", "changes/a", "changes/a/entry.md").unwrap_err();
        assert_eq!(e.line, Some(1));
        let e = read_entry("---\ndate: 2026-01-01\n---\n", "a", "changes/a", "f").unwrap_err();
        assert_eq!((e.key.as_deref(), e.message.as_str()), (Some("title"), "a change needs a title"));
        let e = read_entry("---\ntitle: a\nnonsense\n---\n", "a", "changes/a", "f").unwrap_err();
        assert_eq!(e.line, Some(3));
        let e = read_entry("---\ntitle: a\n", "a", "changes/a", "f").unwrap_err();
        assert_eq!(e.message, "the front matter is not closed by a --- line");
    }

    #[test]
    fn pictures_pair_by_label_in_the_order_views_json_gives() {
        let dir = std::env::temp_dir().join(format!("bomcad-pairs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["seam-after.webp", "seam-before.webp", "flank-before.webp", "flank-after.webp", "2-before.png", "2-after.png", "1-after.jpg", "lone-before.png", "notes.png", "-after.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let views: Value = serde_json::json!({"views": [
            {"name": "seam", "caption": "The seam pier", "before": "seam-before.webp", "after": "seam-after.webp"},
            {"name": "flank", "caption": ""},
            {"pair": 2, "caption": "By number"}
        ]});
        let found = pairs(&dir, "changes/c", Some(&views));
        let shown: Vec<(&str, Option<u32>, Option<&str>, Option<&str>, Option<&str>)> =
            found.iter().map(|p| (p.label.as_str(), p.number, p.caption.as_deref(), p.before.as_deref(), p.after.as_deref())).collect();
        assert_eq!(
            shown,
            [
                ("seam", None, Some("The seam pier"), Some("changes/c/seam-before.webp"), Some("changes/c/seam-after.webp")),
                ("flank", None, None, Some("changes/c/flank-before.webp"), Some("changes/c/flank-after.webp")),
                ("2", Some(2), Some("By number"), Some("changes/c/2-before.png"), Some("changes/c/2-after.png")),
                ("1", Some(1), None, None, Some("changes/c/1-after.jpg")),
                ("lone", None, None, Some("changes/c/lone-before.png"), None),
            ]
        );
        let numbered: Vec<String> = pairs(&dir, "changes/c", Some(&serde_json::json!([{"pair": 1}]))).into_iter().map(|p| p.label).collect();
        assert_eq!(numbered, ["1", "2", "flank", "lone", "seam"], "a views list of one, then number, then label");
        assert_eq!(leading_number("12-side"), Some(12));
        assert_eq!(leading_number("side-12"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! Catalog bindings for parts lists maintained alongside a fixture or subassembly.
use crate::{BomItem, Part, Problem, join};
use serde_json::Value;
use std::path::Path;

pub(super) fn source(base: &str, part: &Part) -> Option<String> {
    join(base, part.bom_more.get("imports")?.get("source")?.as_str()?)
}

pub(super) fn expand(root: &Path, base: &str, file: &str, parts: &mut [Part]) -> Vec<Problem> {
    let mut issues = vec![];
    for part in parts {
        let Some(import) = part.bom_more.get("imports") else {
            continue;
        };
        let id = &part.id;
        let problem = |why: &str| Problem {
            file: file.into(),
            line: part.line,
            key: Some("bom.imports".into()),
            message: format!("{id}: {why}"),
        };
        let Some(path) = source(base, part) else {
            issues.push(problem(
                "an imported parts list needs a source inside the project",
            ));
            continue;
        };
        let contents = root
            .join(&path)
            .canonicalize()
            .ok()
            .filter(|p| p.is_file() && root.canonicalize().is_ok_and(|r| p.starts_with(r)))
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let Some(data) = contents.filter(Value::is_object) else {
            issues.push(problem(&format!("cannot read the parts list at {path}")));
            continue;
        };
        for group in ["parts", "hardware"] {
            let Some(bindings) = import[group].as_object() else {
                continue;
            };
            for (name, binding) in bindings {
                let Some(row) = data[group]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["name"].as_str() == Some(name)))
                else {
                    issues.push(problem(&format!("{name} is missing from {path}")));
                    continue;
                };
                let target = binding
                    .get("material")
                    .or_else(|| binding.get("part"))
                    .and_then(Value::as_str);
                let (Some(target), Some(quantity)) =
                    (target, row["quantity"].as_f64().filter(|q| *q > 0.0))
                else {
                    issues.push(problem(&format!(
                        "{name} needs a part and a positive quantity"
                    )));
                    continue;
                };
                let mut extra = binding.as_object().cloned().unwrap_or_default();
                extra.insert("source".into(), Value::String(path.clone()));
                if let Some(relation) = extra.remove("relationship") {
                    extra.insert("kind".into(), relation);
                    extra.insert("quantity".into(), row["quantity"].clone());
                    extra.insert("unit".into(), "ea".into());
                    if let Some(list) = part
                        .more
                        .entry("relations")
                        .or_insert_with(|| Value::Array(vec![]))
                        .as_array_mut()
                    {
                        list.push(Value::Object(extra));
                    }
                    continue;
                }
                let solids = binding
                    .get("bodies")
                    .or_else(|| binding.get("solids"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                extra.retain(|k, _| {
                    !matches!(k.as_str(), "part" | "material" | "bodies" | "solids")
                });
                part.bom.push(BomItem {
                    part: target.into(),
                    quantity,
                    unit: String::new(),
                    solids,
                    note: row["role"].as_str().map(str::to_owned),
                    more: extra,
                    line: part.line,
                });
            }
        }
    }
    issues
}

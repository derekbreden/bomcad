//! Costs in a ledger kept as Markdown tables: `bom.md` and `labor.md` beside the catalog, read
//! when the catalog states no prices or labor of its own.
use super::Quantities;
use bomcad_project::Project;
use std::collections::BTreeMap;

/// A file beside the catalog, inside the project.
pub(super) fn read(project: &Project, name: &str) -> Option<String> {
    let catalog = project.path(project.catalog_file.as_deref()?);
    let file = catalog.parent()?.join(name).canonicalize().ok()?;
    if !file.starts_with(project.root.canonicalize().ok()?) || !file.is_file() {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

#[derive(Default)]
pub(super) struct Ledger {
    /// Direct cost of one of each part, in dollars.
    pub amounts: BTreeMap<String, f64>,
    pub minutes: BTreeMap<String, f64>,
    pub rate: Option<f64>,
    /// Price rows with no amount.
    pub missing: usize,
    /// Whether either table was read.
    pub read: bool,
}

fn amount(text: &str) -> Option<f64> {
    let token = text
        .trim_start_matches([' ', '[', '*'])
        .split(|c: char| !c.is_ascii_digit() && c != ',' && c != '.')
        .next()?;
    token
        .replace(',', "")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

fn allocate(
    row: &str,
    value: f64,
    root: &str,
    base: &Quantities,
    direct: &mut BTreeMap<String, f64>,
) {
    let targets = row
        .split_once("<!--parts")
        .and_then(|(_, tail)| tail.split_once("-->"))
        .map_or("", |(ids, _)| ids);
    let weights: Vec<_> = targets
        .split_ascii_whitespace()
        .filter_map(|target| {
            let (id, weight) = target
                .trim_matches(',')
                .split_once(':')
                .map_or((target.trim_matches(','), None), |(id, w)| (id, amount(w)));
            let qty = base.get(id)?.0;
            Some((id, qty, weight.unwrap_or(qty)))
        })
        .collect();
    let sum: f64 = weights.iter().map(|entry| entry.2).sum();
    if sum > 0. {
        for (id, qty, weight) in weights {
            *direct.entry(id.into()).or_default() += value * weight / sum / qty;
        }
    } else {
        *direct.entry(root.into()).or_default() += value;
    }
}

pub(super) fn costs(project: &Project) -> Ledger {
    let mut out = Ledger::default();
    let Some(root) = project.cost_root.as_deref().and_then(|id| project.part(id)) else {
        return out;
    };
    let Ok(base) = super::quantities(project, root) else {
        return out;
    };
    for (file, labor) in [("bom.md", false), ("labor.md", true)] {
        let Some(text) = read(project, file) else {
            continue;
        };
        out.read = true;
        if labor {
            out.rate = text
                .split_once("](LABOR_RATE)")
                .and_then(|(head, _)| head.rsplit_once("[$"))
                .and_then(|(_, v)| amount(v));
        }
        let mut in_section = false;
        for line in text.lines() {
            if let Some(title) = line.strip_prefix("## ") {
                in_section = title
                    .split_once('.')
                    .is_some_and(|(n, _)| n.parse::<u32>().is_ok());
                continue;
            }
            if !in_section || !line.starts_with('|') {
                continue;
            }
            let cells = line.trim_end().trim_matches('|');
            let Some((before, last)) = cells.rsplit_once('|') else {
                continue;
            };
            let last = last.split("<!--").next().unwrap_or("").trim();
            if labor {
                if before.trim_start().starts_with("**") {
                    continue;
                }
                if let Some(minutes) = amount(last) {
                    allocate(line, minutes, &root.id, &base, &mut out.minutes);
                }
            } else if line.contains("<!--@") {
                if let Some(usd) = last.split_once('$').and_then(|(_, tail)| amount(tail)) {
                    allocate(line, usd, &root.id, &base, &mut out.amounts);
                } else {
                    out.missing += 1;
                }
            }
        }
    }
    out
}

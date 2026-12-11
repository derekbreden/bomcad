//! Quantities, cost allocations and stock for a single chosen product. Read-only.
mod stock;
use crate::{Failure, Reply, Request, Service, bad, not_found, views};
use bomcad_project::{Found, Part, Project};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

type Quantities = BTreeMap<String, (f64, String)>;

fn visit<'a>(
    project: &'a Project,
    node: &'a Part,
    stack: &mut BTreeSet<&'a str>,
    seen: &mut BTreeSet<&'a str>,
    order: &mut Vec<&'a Part>,
) -> Result<(), Failure> {
    if seen.contains(node.id.as_str()) {
        return Ok(());
    }
    if stack.len() >= 128 || !stack.insert(&node.id) {
        return Err(bad(format!(
            "Check the bill of materials for {}. Its assembly chain repeats or is too deep.",
            node.name
        )));
    }
    for row in &node.bom {
        if let Some(part) = project.part(&row.part) {
            visit(project, part, stack, seen, order)?;
        }
    }
    stack.remove(node.id.as_str());
    seen.insert(&node.id);
    order.push(node);
    Ok(())
}

// Propagate totals in parent-first order so shared subassemblies are expanded only once.
fn quantities(project: &Project, root: &Part) -> Result<Quantities, Failure> {
    let mut order = vec![];
    visit(
        project,
        root,
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
        &mut order,
    )?;
    let mut totals = Quantities::from([(root.id.clone(), (1., "ea".into()))]);
    for node in order.into_iter().rev() {
        let copies = totals[&node.id].0;
        for row in &node.bom {
            let (used, unit) = totals
                .entry(row.part.clone())
                .or_insert_with(|| (0., row.unit.clone()));
            if *unit != row.unit {
                return Err(bad(format!(
                    "{} uses both {unit} and {}. Choose one unit before totaling.",
                    row.part, row.unit
                )));
            }
            *used += copies * row.quantity;
            if !used.is_finite() {
                return Err(bad(format!("The quantity for {} is too large.", row.part)));
            }
        }
    }
    Ok(totals)
}

fn read(project: &Project, name: &str) -> Option<String> {
    let catalog = project.path(project.catalog_file.as_deref()?);
    let file = catalog.parent()?.join(name).canonicalize().ok()?;
    if !file.starts_with(project.root.canonicalize().ok()?) || !file.is_file() {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

#[derive(Default)]
struct Costs {
    dollars: BTreeMap<String, f64>,
    minutes: BTreeMap<String, f64>,
    rate: Option<f64>,
    missing: usize,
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

fn costs(project: &Project) -> Costs {
    let mut out = Costs::default();
    let Some(root) = project.cost_root.as_deref().and_then(|id| project.part(id)) else {
        return out;
    };
    let Ok(base) = quantities(project, root) else {
        return out;
    };
    for (file, labor) in [("bom.md", false), ("labor.md", true)] {
        let Some(text) = read(project, file) else {
            continue;
        };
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
                    allocate(line, usd, &root.id, &base, &mut out.dollars);
                } else {
                    out.missing += 1;
                }
            }
        }
    }
    out
}

pub(crate) fn plan(service: &Service, request: &Request, priced: bool) -> Reply {
    request.allow(&["project", "name", "quantity"])?;
    let project = service.project(request.text("project")?)?;
    let count = request.whole("quantity")?.unwrap_or(1);
    if !(1..=1_000_000).contains(&count) {
        return Err(bad("Choose a build quantity from 1 to 1,000,000."));
    }
    let mut choices: Vec<_> = project.parts.iter().filter(|p| !p.bom.is_empty()).collect();
    choices.sort_by_key(|part| {
        (
            Some(&part.id) != project.cost_root.as_ref(),
            !project.roots.contains(&part.id),
            part.name.to_lowercase(),
        )
    });
    let root = match request.text_or("name")? {
        Some(name) => match views::part(&project, name)? {
            Found::Part(p) if !p.bom.is_empty() => p,
            _ => return Err(bad(format!("{name} has no bill of materials."))),
        },
        None => choices
            .first()
            .copied()
            .ok_or_else(|| not_found("This project has no assembly with a bill of materials."))?,
    };
    let quantities = quantities(&project, root)?;
    let ledger = costs(&project);
    if priced && ledger.dollars.is_empty() {
        return Err(Failure::new(
            "unsupported",
            "This project has no priced bill of materials.",
        ));
    }
    let mut rows = vec![];
    let mut missing = 0;
    let mut unpriced = 0;
    for (id, (qty, unit)) in &quantities {
        if id == &root.id {
            continue;
        }
        let part = project.part(id);
        let assembly = part.is_some_and(|p| !p.bom.is_empty());
        let quantity = qty * count as f64;
        if part.is_none() {
            missing += 1;
        }
        if !assembly && !ledger.dollars.contains_key(id) {
            unpriced += 1;
        }
        let mode = if part.is_some_and(|p| !p.models.is_empty()) {
            "3d"
        } else {
            "parts"
        };
        rows.push(json!({
            "id": id, "name": part.map_or(id, |p| &p.name),
            "kind": part.map_or("missing",|p|p.kind.name()), "assembly":assembly, "quantity":quantity,"unit":unit,
            "usd": ledger.dollars.get(id).map(|price| price * quantity),
            "minutes": ledger.minutes.get(id).map(|mins| mins * quantity),
            "view": part.map(|_|json!({"view":mode,"name":id})),
            "printable":part.is_some_and(|p| !crate::slices::choices(&project,p).is_empty()),
            "usedIn": project.used_in(id).iter().filter(|p| quantities.contains_key(&p.id)).map(|p| &p.name).collect::<Vec<_>>(),
        }));
    }
    let total = |map: &BTreeMap<String, f64>| {
        quantities
            .iter()
            .filter_map(|(id, (qty, _))| map.get(id).map(|value| value * qty * count as f64))
            .reduce(|a, b| a + b)
    };
    rows.sort_by_cached_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
    let assemblies = choices
        .into_iter()
        .map(|part| json!({"id": part.id,"name":part.name,"model":!part.models.is_empty()}))
        .collect::<Vec<_>>();
    let stock = stock::inventory(&project, root, count);
    let partial = project.problems.iter().any(|problem| {
        problem
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("bom") || key == "quantity")
    });
    Ok(json!({
        "id":root.id, "name":root.name, "quantity":count, "assemblies":assemblies, "rows":rows, "stock":stock,
        "usd":total(&ledger.dollars), "minutes":total(&ledger.minutes), "hourlyRate": ledger.rate, "missing":missing,
        "unpriced":unpriced, "unpricedLines":ledger.missing, "partial":partial,
        "costRoot":project.cost_root, "view":{"view":"build","name":root.id,"quantity":count},
    }))
}

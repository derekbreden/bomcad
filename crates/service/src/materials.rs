//! Quantities, costs, stock and what to buy for a single chosen product. Read-only.
mod lots;
mod stock;
mod tables;
use crate::{Failure, Reply, Request, Service, bad, not_found, views};
use bomcad_project::{Found, Part, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Quantities = BTreeMap<String, (f64, String)>;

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
pub(super) fn quantities(project: &Project, root: &Part) -> Result<Quantities, Failure> {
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

/// Direct costs and labor of one of each part, from the catalog's `buy` and `labor_minutes`,
/// else from a ledger kept as Markdown tables.
struct Costs {
    unit: BTreeMap<String, f64>,
    minutes: BTreeMap<String, f64>,
    rate: Option<f64>,
    currency: Option<String>,
    /// Ledger price rows with no amount.
    missing: usize,
}

fn costs(project: &Project) -> Costs {
    let stated = project.config.costs.clone().unwrap_or_default();
    let clean = project.parts.iter().any(|p| !p.buy.is_empty() || p.labor_minutes.is_some());
    if clean {
        return Costs {
            unit: project
                .parts
                .iter()
                .filter_map(|p| {
                    let buy = p.buy.iter().find(|b| b.price.is_some())?;
                    Some((p.id.clone(), buy.price? / buy.pack))
                })
                .collect(),
            minutes: project.parts.iter().filter_map(|p| Some((p.id.clone(), p.labor_minutes?))).collect(),
            rate: stated.labor_rate,
            currency: stated.currency,
            missing: 0,
        };
    }
    let ledger = tables::costs(project);
    Costs {
        unit: ledger.amounts,
        minutes: ledger.minutes,
        rate: stated.labor_rate.or(ledger.rate),
        currency: stated.currency.or_else(|| ledger.read.then(|| "USD".to_owned())),
        missing: ledger.missing,
    }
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
    let default = project
        .cost_root
        .iter()
        .chain(&project.roots)
        .filter_map(|id| project.part(id))
        .find(|part| !part.bom.is_empty())
        .or_else(|| choices.first().copied());
    let root = match request.text_or("name")? {
        Some(name) => match views::part(&project, name)? {
            Found::Part(p) if !p.bom.is_empty() => p,
            _ => return Err(bad(format!("{name} has no bill of materials."))),
        },
        None => default.ok_or_else(|| not_found("This project has no assembly with a bill of materials."))?,
    };
    let quantities = quantities(&project, root)?;
    let ledger = costs(&project);
    if priced && ledger.unit.is_empty() {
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
        if !assembly && !ledger.unit.contains_key(id) {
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
            "unitCost": ledger.unit.get(id),
            "cost": ledger.unit.get(id).map(|price| price * quantity),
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
    let (stock, to_buy, buildable) = match &project.stock {
        Some(file) => {
            let mut order = vec![];
            visit(&project, root, &mut BTreeSet::new(), &mut BTreeSet::new(), &mut order)?;
            order.reverse();
            let planned = stock::plan(&project, file, &order, count);
            (planned.rows, planned.to_buy, planned.buildable)
        }
        None => (lots::inventory(&project, root, count), Value::Null, Value::Null),
    };
    let partial = project.problems.iter().any(|problem| {
        problem
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("bom") || key == "quantity")
    });
    Ok(json!({
        "id":root.id, "name":root.name, "quantity":count, "assemblies":assemblies, "rows":rows, "stock":stock,
        "toBuy":to_buy, "buildable":buildable, "currency":ledger.currency,
        "cost":total(&ledger.unit), "minutes":total(&ledger.minutes), "hourlyRate": ledger.rate, "missing":missing,
        "unpriced":unpriced, "unpricedLines":ledger.missing, "partial":partial,
        "costRoot":project.cost_root, "view":{"view":"build","name":root.id,"quantity":count},
    }))
}
